//! Archiving ended resources (ADR 0064 Archive, #3939).
//!
//! Seven days after a resource homed here reaches an end state of its machine, its home ships a
//! [`Bundle`] (the resource's log entries plus a snapshot of its end state) to the object store,
//! and only once the store is confirmed to hold it does the home remove the resource locally. A
//! standing inbox never ends, so its messages archive one by one: each Message is a resource of
//! its own that ends when it settles or drops.
//!
//! Removal takes two writes. The first deletes the resource's rows, logged as a `delete` entry
//! that replicas apply; the second, a pass later, expunges its entries and identity (#3392 G9),
//! leaving the `expunge` entry as the identity's tombstone. Expunging in the delete's own
//! transaction would raise the home's resume floor past every follower's cursor and send each a
//! fresh snapshot of the whole home. Both are entries of changes written by [`ARCHIVE_WRITER`],
//! which is how the archive knows its own delete (#4024); the bundle is found by the identity.
//!
//! The guarantee before the local, irreversible delete is that every configured store answered
//! the upload and then served back the exact bytes (same SHA-256). It is not a proof of the
//! store's own replication or durability; that is the object store's, and configuring more than
//! one `[[blob_stores]]` store keeps more than one copy. Stores are written in turn, so a failure
//! at a later store leaves the bundle at the earlier ones while the resource stays home; the next
//! attempt writes the same key again, which is idempotent.
//!
//! A plain record that ends with a machine's resource, as a launch's facts end with the launch, is
//! its [`Companion`]: bundled, deleted and expunged with it. A companion left behind by a resource
//! the archive removed without it (a store written before the companion was declared) is an
//! orphan, and the archive ships and removes it on its own once its startup scan finds it: its
//! owner archived, as the owner's delete or expunge entry says. A companion whose owner this store
//! has never held is not an orphan.
//!
//! Bundles are named by the resource's identity ([`bundle_key`]), so a reader holding only the
//! kind, name and home finds one. The [`Archiver`] keeps no state of its own that a restart would
//! lose: it finds candidates with the startup scan, then follows the home's log.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_address::encode;
use flotilla_schema::{engine::Entry, By, Cause, ChangeHeader, Code, CodeEnum, Event, Identity, Kind, KindCode, NewChange, Timestamp};
use flotilla_schema_sqlite::{Read, ResourceId, Snapshot, Stamp, Store, StoreError, Write, MAX_PAGE};
use flotilla_state_machines::{Machine, Resource};
use serde::{Deserialize, Serialize};

const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;

/// How long a resource stays at its home after reaching an end state (ADR 0064).
pub const ARCHIVE_AFTER_MICROS: i64 = 7 * DAY_MICROS;

/// The writer of the changes of the archive's `delete` and `expunge` entries.
pub const ARCHIVE_WRITER: &str = "system:archive";

/// The bundle format this generation writes. A later generation adds fields with serde defaults
/// and keeps decoding this one (ADR 0047). Format 2 carries the entries' changes (#4024); format 1
/// was written only before any production store archived, so none exists.
pub const BUNDLE_FORMAT: u32 = 2;

/// The media type of an uploaded bundle.
pub const BUNDLE_MEDIA_TYPE: &str = "application/vnd.flotilla.archive-bundle+cbor";

/// Bounds of one encoded bundle: a long-lived resource's entries, each within the log's limits.
/// A bundle is built, uploaded and read back whole in memory, once per store, so these bounds are
/// also the shipper's peak memory per resource. One past them never encodes: it stays at its home
/// and, a day past due, raises the archive alert rather than shipping partially.
pub const BUNDLE_LIMITS: flotilla_cbor::Limits =
    flotilla_cbor::Limits { max_message: 256 * 1024 * 1024, max_depth: 32, max_elements: 1 << 22, max_byte_string: 16 * 1024 * 1024 };

/// One archived resource: its end state as stored, every entry of its history in sequence order,
/// and the changes those entries belong to: who wrote each, when and from what (#4024). Applying
/// the changes and entries to an empty store of another home, as replication applies a home's,
/// rebuilds the snapshot ([`Bundle::replay`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
    pub format: u32,
    pub snapshot: Snapshot,
    pub entries: Vec<Event>,
    #[serde(default)]
    pub changes: Vec<ChangeHeader>,
}

impl Bundle {
    pub fn identity(&self) -> Identity {
        Identity { kind: self.snapshot.kind, name: self.snapshot.name.clone(), home: self.snapshot.home.clone() }
    }

    pub fn encode(&self) -> Result<Vec<u8>, ArchiveError> {
        flotilla_cbor::to_vec(self, &BUNDLE_LIMITS).map_err(|error| ArchiveError::Encoding(error.to_string()))
    }

    /// Refuses a format this generation does not know, and entries that are not the snapshot's
    /// resource's.
    pub fn decode(bytes: &[u8]) -> Result<Bundle, ArchiveError> {
        let bundle: Bundle = flotilla_cbor::from_slice(bytes, &BUNDLE_LIMITS).map_err(|error| ArchiveError::Encoding(error.to_string()))?;
        if bundle.format != BUNDLE_FORMAT {
            return Err(ArchiveError::Format(bundle.format));
        }
        let identity = bundle.identity();
        if let Some(entry) = bundle.entries.iter().find(|entry| entry.identity() != identity) {
            return Err(ArchiveError::Encoding(format!("entry {} is not the bundle's resource", entry.home_seq)));
        }
        Ok(bundle)
    }

    /// Applies the entries to `store`, whose home must not be the bundle's, and returns the
    /// resource as `store` then holds it. A home's log is taken whole, so each position another
    /// resource had is an empty change there.
    pub fn replay(&self, store: &mut Store) -> Result<Option<Snapshot>, StoreError> {
        let mut write = store.write()?;
        let identity = self.identity();
        let changes = self.changes.iter().cloned().map(Entry::Change);
        let mut entries: Vec<Entry> = changes.chain(self.entries.iter().cloned().map(Entry::Event)).collect();
        entries.sort_by_key(Entry::position);
        let mut next = 1;
        for entry in &entries {
            for seq in next..entry.position() {
                let writer = "another resource's".to_owned();
                let (home, at) = (identity.home.clone(), Timestamp(0));
                write.record_change(&ChangeHeader { home, seq, writer, at, items: Vec::new(), by: By::Nobody })?;
            }
            next = entry.position() + 1;
            match entry {
                Entry::Change(change) => write.record_change(change)?,
                Entry::Event(event) => drop(write.apply(event)?),
            }
        }
        write.commit()?;
        let mut read = store.read()?;
        match read.resolve(identity.kind, &identity.name, &identity.home)? {
            Some(id) => read.load_snapshot(id),
            None => Ok(None),
        }
    }
}

/// The object key of a resource's bundle: `archive/<home>/<kind code>/<name>`, each segment
/// percent-encoded as an address's are, outside the URI-unreserved characters, so the key is its
/// own canonical path.
pub fn bundle_key(identity: &Identity) -> String {
    format!("archive/{}/{}/{}", encode(&identity.home), encode(identity.kind.as_str()), encode(&identity.name))
}

/// Why the archive could not do what it was asked.
#[derive(Debug)]
pub enum ArchiveError {
    Store(StoreError),
    /// A bundle or note that does not encode or decode.
    Encoding(String),
    /// A bundle format this generation does not read.
    Format(u32),
    /// A kind the archive does not know.
    UnknownKind(KindCode),
    /// The resource is no longer stored here.
    Missing(Identity),
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(error) => write!(f, "{error}"),
            Self::Encoding(error) => write!(f, "archive bundle: {error}"),
            Self::Format(format) => write!(f, "archive bundle format {format} is not readable here"),
            Self::UnknownKind(kind) => write!(f, "kind {kind} is not archived"),
            Self::Missing(identity) => write!(f, "{}/{}/{} is not stored here", identity.home, identity.kind, identity.name),
        }
    }
}

impl std::error::Error for ArchiveError {}

impl From<StoreError> for ArchiveError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// A stored resource's standing, as the archive sees it.
enum Status {
    /// No current row: never stored, or deleted.
    Absent,
    Live,
    /// At an end since this time.
    Ended(Timestamp),
}

type Ended = fn(&mut Read<'_>, ResourceId, &BTreeSet<Code>) -> Result<Status, StoreError>;
type Delete = fn(&mut Write<'_>, Stamp, flotilla_schema_sqlite::ChangeId) -> Result<(), StoreError>;
type Expunge = fn(&mut Write<'_>, ResourceId, flotilla_schema_sqlite::ChangeId) -> Result<u64, StoreError>;

struct ArchiveKind {
    /// The codes of the machine's end labels: what an edge entry's `to` names.
    ends: BTreeSet<Code>,
    ended: Ended,
    delete: Delete,
    expunge: Expunge,
    /// Plain kinds whose record of the same name and home ends with this resource.
    companions: Vec<CompanionKind>,
}

/// A plain kind whose record named and homed as one of [`Companion::Owner`]'s resources ends with
/// that resource, as a launch's facts end with the launch. Declared where the kind is, so the
/// archive and the writers that need the pairing read it from one place
/// ([`ArchiveKinds::companion`]).
pub trait Companion: Kind {
    /// The machine whose resource this record ends with.
    type Owner: Machine;
}

/// A plain kind archived with a machine's resource: its record of the same name and home is
/// bundled with it, deleted in the same change and expunged in the same pass. A companion is
/// written once and never changes, so the version it is deleted at is the version bundled.
struct CompanionKind {
    code: KindCode,
    delete: Delete,
    expunge: Expunge,
}

fn delete_kind<K: Kind>(write: &mut Write<'_>, stamp: Stamp, change: flotilla_schema_sqlite::ChangeId) -> Result<(), StoreError> {
    write.delete::<K>(stamp, change)
}

fn expunge_kind<K: Kind>(write: &mut Write<'_>, id: ResourceId, change: flotilla_schema_sqlite::ChangeId) -> Result<u64, StoreError> {
    write.expunge::<K>(id, change)
}

/// The machines whose ended resources archive, each by its stored kind.
#[derive(Default)]
pub struct ArchiveKinds {
    kinds: BTreeMap<KindCode, ArchiveKind>,
}

impl ArchiveKinds {
    pub fn new() -> Self {
        Self::default()
    }

    /// Archive `M`'s resources once they reach one of its declared ends.
    pub fn with<M>(mut self) -> Self
    where
        M: Machine,
        Resource<M>: Kind,
    {
        fn ended<M: Machine>(read: &mut Read<'_>, id: ResourceId, ends: &BTreeSet<Code>) -> Result<Status, StoreError>
        where
            Resource<M>: Kind,
        {
            let loaded = match read.load::<Resource<M>>(id) {
                Ok(loaded) => loaded,
                // Kept, and not known to have ended.
                Err(StoreError::Unreadable { .. }) => return Ok(Status::Live),
                Err(error) => return Err(error),
            };
            Ok(match loaded {
                None => Status::Absent,
                Some(loaded) if ends.contains(&loaded.value.label().code()) => Status::Ended(loaded.value.since()),
                Some(_) => Status::Live,
            })
        }
        let ends = M::definition().ends().iter().map(|end| end.state.code()).collect();
        self.kinds.insert(
            Resource::<M>::CODE,
            ArchiveKind {
                ends,
                ended: ended::<M>,
                delete: delete_kind::<Resource<M>>,
                expunge: expunge_kind::<Resource<M>>,
                companions: Vec::new(),
            },
        );
        self
    }

    /// Archive `K`'s record named and homed as each of its owner's resources with that resource:
    /// a plain record fixed for one resource's life (an Environment launch's facts), which reaches
    /// no end of its own. Its owner must already archive.
    pub fn companion<K>(mut self) -> Self
    where
        K: Companion,
        Resource<K::Owner>: Kind,
    {
        let kind = self.kinds.get_mut(&Resource::<K::Owner>::CODE).expect("a companion's machine archives");
        kind.companions.push(CompanionKind { code: K::CODE, delete: delete_kind::<K>, expunge: expunge_kind::<K> });
        self
    }

    /// The codes of the machines' kinds that archive.
    pub fn codes(&self) -> impl Iterator<Item = KindCode> + '_ {
        self.kinds.keys().copied()
    }

    /// The codes of the companion kinds, each with its owner's.
    pub fn companions(&self) -> impl Iterator<Item = (KindCode, KindCode)> + '_ {
        self.kinds.iter().flat_map(|(owner, kind)| kind.companions.iter().map(move |companion| (companion.code, *owner)))
    }

    fn get(&self, kind: KindCode) -> Result<&ArchiveKind, ArchiveError> {
        self.kinds.get(&kind).ok_or(ArchiveError::UnknownKind(kind))
    }

    /// A companion kind by its code, with its owner's code.
    fn companion_of(&self, kind: KindCode) -> Option<(KindCode, &CompanionKind)> {
        self.kinds
            .iter()
            .find_map(|(owner, held)| held.companions.iter().find(|companion| companion.code == kind).map(|companion| (*owner, companion)))
    }
}

/// Where a candidate is in archiving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// At an end state since `ended_at`; ships seven days later.
    Ended,
    /// Shipped and deleted at `at`; its expunge is next.
    Deleted { at: Timestamp },
}

/// One resource homed here that is waiting to archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub identity: Identity,
    /// When the resource entered its end state.
    pub ended_at: Timestamp,
    pub stage: Stage,
}

impl Candidate {
    /// When the resource is due to ship.
    pub fn due(&self) -> Timestamp {
        due_from(self.ended_at)
    }
}

/// What is due at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Due {
    /// Bundle, upload and, once confirmed, delete.
    Ship(Identity),
    /// Expunge a shipped resource.
    Expunge(Identity),
}

/// A bundle ready to upload, or why there is none.
#[derive(Debug)]
pub enum Prepared {
    Ready {
        bundle: Box<Bundle>,
        version: u64,
        /// The bundles of its companions' records, each shipped under its own identity.
        companions: Vec<Bundle>,
    },
    /// It is no longer stored, or no longer at an end.
    Gone,
}

/// When a candidate ended, and when the archive deleted it if it has.
#[derive(Clone, Copy)]
struct Times {
    ended_at: Timestamp,
    deleted_at: Option<Timestamp>,
}

/// One kind's candidates, each name held once: by name, and in the order they fall due, so what is
/// due is found without looking at what is not.
#[derive(Default)]
struct Candidates {
    named: BTreeMap<Arc<str>, Times>,
    /// The ended ones, by when they ended.
    ended: BTreeSet<(Timestamp, Arc<str>)>,
    /// The deleted ones, by when the archive deleted them.
    deleted: BTreeSet<(Timestamp, Arc<str>)>,
}

impl Candidates {
    fn insert(&mut self, name: &str, times: Times) {
        let name = self.remove(name).unwrap_or_else(|| Arc::from(name));
        match times.deleted_at {
            Some(at) => self.deleted.insert((at, Arc::clone(&name))),
            None => self.ended.insert((times.ended_at, Arc::clone(&name))),
        };
        self.named.insert(name, times);
    }

    /// Removes the candidate, giving back its name as it was held.
    fn remove(&mut self, name: &str) -> Option<Arc<str>> {
        let (name, times) = self.named.remove_entry(name)?;
        let (order, at) = match times.deleted_at {
            Some(at) => (&mut self.deleted, at),
            None => (&mut self.ended, times.ended_at),
        };
        let held = (at, name);
        order.remove(&held);
        Some(held.1)
    }

    /// The ended ones due to ship `micros` or longer before `now`, the longest overdue first.
    fn past_due(&self, now: Timestamp, micros: i64) -> impl Iterator<Item = &(Timestamp, Arc<str>)> {
        self.ended.iter().take_while(move |(ended_at, _)| now >= due_from(*ended_at).saturating_add(micros))
    }
}

/// When a resource that ended at `ended_at` is due to ship.
fn due_from(ended_at: Timestamp) -> Timestamp {
    ended_at.saturating_add(ARCHIVE_AFTER_MICROS)
}

/// One home's archive candidates, kept up to date from its store.
pub struct Archiver {
    home: String,
    kinds: ArchiveKinds,
    /// The home sequence of the last log entry seen; `None` before the startup scan.
    cursor: Option<u64>,
    candidates: BTreeMap<KindCode, Candidates>,
}

impl Archiver {
    pub fn new(home: impl Into<String>, kinds: ArchiveKinds) -> Self {
        Self { home: home.into(), kinds, cursor: None, candidates: BTreeMap::new() }
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    /// Every candidate, by kind and name.
    pub fn candidates(&self) -> impl Iterator<Item = Candidate> + '_ {
        self.candidates.iter().flat_map(|(kind, candidates)| {
            candidates.named.iter().map(|(name, times)| Candidate {
                identity: self.identity(*kind, name),
                ended_at: times.ended_at,
                stage: times.deleted_at.map_or(Stage::Ended, |at| Stage::Deleted { at }),
            })
        })
    }

    fn identity(&self, kind: KindCode, name: &str) -> Identity {
        Identity { kind, name: name.to_owned(), home: self.home.clone() }
    }

    fn times(&self, identity: &Identity) -> Option<Times> {
        self.candidates.get(&identity.kind)?.named.get(identity.name.as_str()).copied()
    }

    fn insert(&mut self, identity: &Identity, times: Times) {
        self.candidates.entry(identity.kind).or_default().insert(&identity.name, times);
    }

    fn remove(&mut self, identity: &Identity) {
        if let Some(candidates) = self.candidates.get_mut(&identity.kind) {
            candidates.remove(&identity.name);
        }
    }

    /// Brings the candidates up to date: the first call scans every archived kind's resources
    /// homed here (including those deleted by an interrupted archive), and every call then reads
    /// the home's log after the last entry it saw.
    pub fn refresh(&mut self, store: &mut Store) -> Result<(), ArchiveError> {
        let mut read = store.read()?;
        let mut cursor = match self.cursor {
            Some(cursor) => cursor,
            None => {
                let cursor = read.last_sequence(&self.home)?;
                self.scan(&mut read)?;
                cursor
            }
        };
        let mut changes = BTreeMap::new();
        loop {
            let entries = read.changes_since(&self.home, cursor, MAX_PAGE)?;
            let Some(last) = entries.last() else { break };
            cursor = last.home_seq;
            for entry in &entries {
                let change = match changes.entry(entry.change) {
                    std::collections::btree_map::Entry::Occupied(held) => held.into_mut(),
                    std::collections::btree_map::Entry::Vacant(slot) => slot.insert(change_of(&mut read, entry)?),
                };
                self.follow(entry, change);
            }
        }
        self.cursor = Some(cursor);
        Ok(())
    }

    /// Takes in companion record `id`, known as `identity`, as a candidate when it is an orphan:
    /// held while `owner` is archived, or deleted by the archive after `owner` was expunged (a
    /// companion deleted with a still-held owner is expunged with it). A companion whose owner
    /// this store holds live, or has never held, stays. Only the startup scan looks: this
    /// archiver deletes and expunges companions in their owner's own change, so an orphan is left
    /// only by an older build's delete, written before this process started.
    fn consider_companion(
        &mut self,
        read: &mut Read<'_>,
        id: ResourceId,
        identity: &Identity,
        owner: &Identity,
    ) -> Result<(), ArchiveError> {
        let deleted_at = if read.load_snapshot(id)?.is_some() {
            if !archived(read, owner)? {
                return Ok(());
            }
            None
        } else {
            if read.resolve(owner.kind, &owner.name, &owner.home)?.is_some() || !read.expunged(owner)? {
                return Ok(());
            }
            let Some(change) = read.last_change(id)? else { return Ok(()) };
            if change.writer != ARCHIVE_WRITER {
                return Ok(());
            }
            Some(change.at)
        };
        // An orphan's owner ended no earlier than the record was written, and was archived a week
        // after that end at the soonest, so the record's own write stands in for the end: it is
        // due already.
        let Some(written) = read.last_change(id)? else { return Ok(()) };
        self.insert(identity, Times { ended_at: written.at, deleted_at });
        Ok(())
    }

    fn scan(&mut self, read: &mut Read<'_>) -> Result<(), ArchiveError> {
        for (code, kind) in &self.kinds.kinds {
            let candidates = self.candidates.entry(*code).or_default();
            let mut after = None;
            loop {
                let ids = read.identity_page(&self.home, *code, after, MAX_PAGE)?;
                let Some(last) = ids.last().copied() else { break };
                after = Some(last);
                for id in ids {
                    let Some((identity, seq)) = read.identity(id)? else { continue };
                    match (kind.ended)(read, id, &kind.ends)? {
                        Status::Ended(ended_at) => {
                            candidates.insert(&identity.name, Times { ended_at, deleted_at: None });
                        }
                        // A deleted resource is the archive's when its last entry is the archive's delete.
                        Status::Absent => {
                            let Some(entry) = read.changes(id, seq.saturating_sub(1), 1)?.pop() else { continue };
                            let change = change_of(read, &entry)?;
                            if archived_delete(&entry, &change) {
                                candidates.insert(&identity.name, Times { ended_at: change.at, deleted_at: Some(change.at) });
                            }
                        }
                        Status::Live => {}
                    }
                }
            }
        }
        // Then the companions an archived owner left behind.
        let companions: Vec<(KindCode, KindCode)> = self.kinds.companions().collect();
        for (code, owner) in companions {
            let mut after = None;
            loop {
                let ids = read.identity_page(&self.home, code, after, MAX_PAGE)?;
                let Some(last) = ids.last().copied() else { break };
                after = Some(last);
                for id in ids {
                    let Some((identity, _)) = read.identity(id)? else { continue };
                    let owned = Identity { kind: owner, ..identity.clone() };
                    self.consider_companion(read, id, &identity, &owned)?;
                }
            }
        }
        Ok(())
    }

    fn follow(&mut self, entry: &Event, change: &ChangeHeader) {
        if entry.cause == Cause::Expunge {
            if let Some(expunged) = &entry.effect.expunged {
                self.remove(expunged);
            }
            return;
        }
        let identity = entry.identity();
        let Ok(kind) = self.kinds.get(entry.kind) else {
            // An orphaned companion the archive took in moves on as its own deletes it.
            if let Some(times) = self.times(&identity).filter(|_| archived_delete(entry, change)) {
                self.insert(&identity, Times { deleted_at: Some(change.at), ..times });
            }
            return;
        };
        match &entry.cause {
            Cause::Edge { to, .. } if kind.ends.contains(to) => {
                self.insert(&identity, Times { ended_at: change.at, deleted_at: None });
            }
            Cause::Delete if archived_delete(entry, change) => {
                let ended_at = self.times(&identity).map_or(change.at, |times| times.ended_at);
                self.insert(&identity, Times { ended_at, deleted_at: Some(change.at) });
            }
            // A delete the archive did not write: nothing was shipped, so nothing is expunged.
            Cause::Delete => self.remove(&identity),
            _ => {}
        }
    }

    /// What is due at `now`, of each kind in the order it fell due: ships seven days after the end,
    /// and expunges `grace_micros` after the delete, so followers have applied the delete before
    /// the expunge raises the resume floor.
    pub fn due(&self, now: Timestamp, grace_micros: i64) -> Vec<Due> {
        let mut due = Vec::new();
        for (kind, candidates) in &self.candidates {
            due.extend(candidates.past_due(now, 0).map(|(_, name)| Due::Ship(self.identity(*kind, name))));
            let deleted = candidates.deleted.iter().take_while(|(at, _)| now >= at.saturating_add(grace_micros));
            due.extend(deleted.map(|(_, name)| Due::Expunge(self.identity(*kind, name))));
        }
        due
    }

    /// The ended resources still here `overdue_micros` or longer after they fell due to ship, the
    /// longest overdue first.
    pub fn overdue(&self, now: Timestamp, overdue_micros: i64) -> Vec<Candidate> {
        let mut overdue: Vec<Candidate> = self
            .candidates
            .iter()
            .flat_map(|(kind, candidates)| {
                candidates.past_due(now, overdue_micros).map(|(ended_at, name)| Candidate {
                    identity: self.identity(*kind, name),
                    ended_at: *ended_at,
                    stage: Stage::Ended,
                })
            })
            .collect();
        overdue.sort_by_key(|candidate| candidate.ended_at);
        overdue
    }

    /// The first time after `now` that a candidate falls due to ship, has been due for
    /// `overdue_micros`, or falls due to expunge. No candidate past the first of each is looked at.
    pub fn next_due(&self, now: Timestamp, grace_micros: i64, overdue_micros: i64) -> Option<Timestamp> {
        let after = |order: &BTreeSet<(Timestamp, Arc<str>)>, wait: i64| {
            order.iter().map(|(at, _)| at.saturating_add(wait)).find(|at| *at > now)
        };
        self.candidates
            .values()
            .flat_map(|candidates| {
                [
                    after(&candidates.ended, ARCHIVE_AFTER_MICROS),
                    after(&candidates.ended, ARCHIVE_AFTER_MICROS.saturating_add(overdue_micros)),
                    after(&candidates.deleted, grace_micros),
                ]
            })
            .flatten()
            .min()
    }

    /// The bundle of an ended resource: its snapshot and every entry of its history. A candidate
    /// that is no longer stored, or no longer at an end, is dropped, so the candidates (and the
    /// alert counted from them) follow the store rather than wait for a later log entry.
    pub fn prepare(&mut self, store: &mut Store, identity: &Identity) -> Result<Prepared, ArchiveError> {
        let prepared = self.bundle(store, identity)?;
        if matches!(prepared, Prepared::Gone) {
            self.remove(identity);
        }
        Ok(prepared)
    }

    fn bundle(&self, store: &mut Store, identity: &Identity) -> Result<Prepared, ArchiveError> {
        if let Some((owner, _)) = self.kinds.companion_of(identity.kind) {
            return self.orphan_bundle(store, identity, owner);
        }
        let kind = self.kinds.get(identity.kind)?;
        let mut read = store.read()?;
        let Some(id) = read.resolve(identity.kind, &identity.name, &identity.home)? else { return Ok(Prepared::Gone) };
        if !matches!((kind.ended)(&mut read, id, &kind.ends)?, Status::Ended(_)) {
            return Ok(Prepared::Gone);
        }
        let Some(bundle) = bundle_of(&mut read, id, identity)? else { return Ok(Prepared::Gone) };
        let mut companions = Vec::new();
        for companion in &kind.companions {
            let held = Identity { kind: companion.code, ..identity.clone() };
            let Some(id) = read.resolve(held.kind, &held.name, &held.home)? else { continue };
            companions.extend(bundle_of(&mut read, id, &held)?);
        }
        let version = bundle.snapshot.version;
        Ok(Prepared::Ready { bundle: Box::new(bundle), version, companions })
    }

    /// The bundle of an orphaned companion: held while its owner is archived.
    fn orphan_bundle(&self, store: &mut Store, identity: &Identity, owner: KindCode) -> Result<Prepared, ArchiveError> {
        let mut read = store.read()?;
        let Some(id) = read.resolve(identity.kind, &identity.name, &identity.home)? else { return Ok(Prepared::Gone) };
        if !archived(&mut read, &Identity { kind: owner, ..identity.clone() })? {
            return Ok(Prepared::Gone);
        }
        let Some(bundle) = bundle_of(&mut read, id, identity)? else { return Ok(Prepared::Gone) };
        let version = bundle.snapshot.version;
        Ok(Prepared::Ready { bundle: Box::new(bundle), version, companions: Vec::new() })
    }

    /// Deletes a shipped resource at the version its bundle holds; a resource that moved since is
    /// refused (`Conflict`) and ships again.
    pub fn delete(&self, store: &mut Store, identity: &Identity, version: u64, at: Timestamp) -> Result<(), ArchiveError> {
        let mut write = store.write()?;
        let id = write.resolve(identity.kind, &identity.name, &identity.home)?.ok_or_else(|| ArchiveError::Missing(identity.clone()))?;
        let change = write.open_change(&NewChange::new(ARCHIVE_WRITER, at))?;
        if let Some((_, orphan)) = self.kinds.companion_of(identity.kind) {
            (orphan.delete)(&mut write, Stamp { id, version }, change)?;
            write.commit()?;
            return Ok(());
        }
        let kind = self.kinds.get(identity.kind)?;
        (kind.delete)(&mut write, Stamp { id, version }, change)?;
        for companion in &kind.companions {
            let Some(id) = write.resolve(companion.code, &identity.name, &identity.home)? else { continue };
            let Some(held) = write.load_snapshot(id)? else { continue };
            (companion.delete)(&mut write, Stamp { id, version: held.version }, change)?;
        }
        write.commit()?;
        Ok(())
    }

    /// Expunges a shipped, deleted resource. `false` while another resource's row still refers to
    /// it: its identity stays as the tombstone that routes reads to the bundle, and the expunge is
    /// retried on a later pass.
    pub fn expunge(&self, store: &mut Store, identity: &Identity, at: Timestamp) -> Result<bool, ArchiveError> {
        let orphan = self.kinds.companion_of(identity.kind).map(|(_, orphan)| orphan.expunge);
        let (expunge, companions) = match orphan {
            Some(expunge) => (expunge, &[][..]),
            None => {
                let kind = self.kinds.get(identity.kind)?;
                (kind.expunge, &kind.companions[..])
            }
        };
        let mut write = store.write()?;
        let Some(id) = write.resolve(identity.kind, &identity.name, &identity.home)? else { return Ok(true) };
        // Asked before a change is opened, which copies nodes of the state: every pass asks again.
        if write.is_referenced(identity) {
            return Ok(false);
        }
        let change = write.open_change(&NewChange::new(ARCHIVE_WRITER, at))?;
        // Companions refer to nothing, so theirs go first, in the same change. One still held was
        // left behind by an older delete: it ships as an orphan first, and is expunged as one.
        for companion in companions {
            if let Some(held) = write.resolve(companion.code, &identity.name, &identity.home)? {
                if write.load_snapshot(held)?.is_none() {
                    (companion.expunge)(&mut write, held, change)?;
                }
            }
        }
        expunge(&mut write, id, change)?;
        write.commit()?;
        Ok(true)
    }
}

/// Whether `identity` was archived as this store reads it: its rows deleted by the archive, or its
/// identity expunged, leaving the tombstone. A resource this store never held, or whose rows a
/// replica reset cleared, was not.
pub fn archived(read: &mut Read<'_>, identity: &Identity) -> Result<bool, StoreError> {
    match read.resolve(identity.kind, &identity.name, &identity.home)? {
        Some(id) => Ok(read.load_snapshot(id)?.is_none() && read.last_change(id)?.is_some_and(|change| change.writer == ARCHIVE_WRITER)),
        None => read.expunged(identity),
    }
}

/// The bundle of resource `id`, known as `identity`: its stored snapshot, every entry about it and
/// those entries' changes. `None` when it holds no row.
fn bundle_of(read: &mut Read<'_>, id: ResourceId, identity: &Identity) -> Result<Option<Bundle>, ArchiveError> {
    let Some(snapshot) = read.load_snapshot(id)? else { return Ok(None) };
    let mut entries: Vec<Event> = Vec::new();
    loop {
        let after = entries.last().map_or(0, |entry| entry.home_seq);
        let page = read.changes(id, after, MAX_PAGE)?;
        if page.is_empty() {
            break;
        }
        entries.extend(page);
    }
    let mut changes = Vec::new();
    for seq in entries.iter().map(|entry| entry.change).collect::<BTreeSet<_>>() {
        changes.push(read.change(&identity.home, seq)?.ok_or_else(|| ArchiveError::Missing(identity.clone()))?);
    }
    Ok(Some(Bundle { format: BUNDLE_FORMAT, snapshot, entries, changes }))
}

/// The change `entry` belongs to, as this store holds it.
fn change_of(read: &mut Read<'_>, entry: &Event) -> Result<ChangeHeader, ArchiveError> {
    read.change(&entry.home, entry.change)?.ok_or_else(|| ArchiveError::Missing(entry.identity()))
}

/// Whether `entry`, of `change`, is the archive's delete of its resource. A delete written by
/// another writer is not the archive's.
fn archived_delete(entry: &Event, change: &ChangeHeader) -> bool {
    entry.cause == Cause::Delete && change.writer == ARCHIVE_WRITER
}
