//! The store: the state its logs build, held in memory, over the log on disk.
//!
//! Logical rows carry strings, identities and hashes. Records live in memory as rows; the documents
//! they name, and every entry, are read from the log when they are asked for. See [`crate::line`]
//! for how a write becomes the state others read.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, PoisonError, Weak,
    },
};

use flotilla_schema::{
    engine::DocumentSource,
    engine::{
        snapshot::{SnapshotDeleted, SnapshotDocument, SnapshotRecord, SnapshotTable},
        Batch, Entry, EntryLog, FullCopy, History, LogError, LogStep, LogWrite, Logged, PageLimit, Saved, SnapshotPart, Started, What, Why,
        Written,
    },
    reads::{self, ReadShape},
    whole_log_topic, By, Cause, Cell, Change, ChangeHeader, Code, CreatedAt, DecodeError, Decoder, Edge, Effect, Encoder, Event, Hash,
    Identity, IndexQuery, Kind, KindCode, KindRegistry, NewChange, RecordName as Named, Rows, Timestamp, Value,
};

use crate::{
    checks::check_rows,
    effects,
    engine_state::{Flat, Found, MemoryReading, MemoryState, Placed},
    entry_log::Lent,
    error::{Malformed, StoreError},
    line::{Base, Core, LogCheck, Permit, Replayed, Temporary, Told},
    query::{page_limit, Cursor, Page},
    record::{
        AboutCursor, AboutPage, Applied, CarriedEdges, CarriedEntry, ChangeId, InChange, Loaded, NeedsReceipts, ResourceId, Snapshot,
        Stamp, TableHeader,
    },
    sql::KindSql,
    stream::{self, CommitListener, HeardListener, Watermark},
    table_read::{self, LogOrder, LogSince, Positions, TableRead},
    SharedOptions, SqliteLog, StoreOptions,
};

/// The bytes of entries one page of changes holds at most, after its first.
pub const MAX_CHANGES_PAGE_BYTES: usize = 32 * 1024 * 1024;

/// The term this build writes its batches under: a host is its own log's one writer.
const TERM: u64 = 1;

/// One handle on a store: what a reader is given, or what holds the turn to write.
pub struct Store {
    core: Arc<Core>,
    /// The turn to write, while this handle has it.
    permit: Option<Permit>,
    /// It is a held lock: it takes the turn again for what follows a commit.
    holds: bool,
}

/// How many stores [`Store::in_memory`] has opened: each has a directory of its own.
static IN_MEMORY: AtomicU64 = AtomicU64::new(0);

impl Store {
    /// The store over the log at `path`, homed at `home` and holding `kinds`; created if absent.
    pub fn open(path: &Path, home: &str, kinds: KindRegistry) -> Result<Store, StoreError> {
        Store::open_with(path, home, kinds, StoreOptions::default())
    }

    pub fn open_with(path: &Path, home: &str, kinds: KindRegistry, options: StoreOptions) -> Result<Store, StoreError> {
        Ok(Store::over(Core::open(path, home, kinds, options, None)?))
    }

    /// The store at `path` as it is now, to read alone: a running daemon may be writing it, and
    /// nothing is created or written. It writes as no home, so every home in it is another's.
    pub fn inspect(path: &Path, kinds: KindRegistry) -> Result<Store, StoreError> {
        Store::inspect_as(path, "", kinds)
    }

    /// [`Store::inspect`], as `home`: what a daemon of that home reads, every write refused.
    pub fn inspect_as(path: &Path, home: &str, kinds: KindRegistry) -> Result<Store, StoreError> {
        Ok(Store::over(Core::over(SqliteLog::inspect(path)?, path, home, kinds, StoreOptions::default(), None)?))
    }

    /// Reads every kept snapshot and every entry of the file, as a build is checked to before a
    /// host starts on it: what it cannot read is named, by log.
    pub fn check(&self) -> Result<Vec<LogCheck>, StoreError> {
        self.core.check()
    }

    /// Replays each log as far back as it goes and compares what that gives with the state held:
    /// what the snapshots a start uses must add nothing to and lose nothing of.
    pub fn replayed(&self) -> Result<Vec<Replayed>, StoreError> {
        self.core.replayed()
    }

    /// Runs `op` between two of the log's commits, none starting until it returns: for a copy of
    /// the file as a process's death would leave it. Every write reported done is in the file.
    pub fn between_commits<T>(&self, op: impl FnOnce() -> T) -> T {
        let _hold = self.core.log.hold_writes();
        op()
    }

    /// The homes whose logs this store holds, by name.
    pub fn held_homes(&self) -> Vec<String> {
        self.core.published().log_names().map(ToString::to_string).collect()
    }

    /// A store of its own that lasts as long as its handles: for tests.
    pub fn in_memory(home: &str, kinds: KindRegistry) -> Result<Store, StoreError> {
        let number = IN_MEMORY.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("flotilla-store-{}-{number}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(LogError::storage)?;
        let path = dir.join("engine.sqlite");
        Ok(Store::over(Core::open(
            &path,
            home,
            kinds,
            StoreOptions { log: SharedOptions { flush: false, ..SharedOptions::default() }, ..StoreOptions::default() },
            Some(Arc::new(Temporary(dir))),
        )?))
    }

    /// This store as a build of `kinds` homed at `home` finds it at its next start: closed, and
    /// opened again. For tests of an [`in_memory`](Self::in_memory) store.
    pub fn restarted(self, home: &str, kinds: KindRegistry, options: StoreOptions) -> Result<Store, StoreError> {
        let (path, kept) = (self.core.path().to_owned(), self.core.kept.clone());
        let log = SharedOptions { flush: self.core.options.log.flush, ..options.log };
        drop(self);
        Ok(Store::over(Core::open(&path, home, kinds, StoreOptions { log, ..options }, kept)?))
    }

    pub(crate) fn over(core: Arc<Core>) -> Store {
        Store { core, permit: None, holds: false }
    }

    pub(crate) fn holding(core: &Arc<Core>) -> Store {
        Store { core: Arc::clone(core), permit: Some(core.take_turn()), holds: true }
    }

    pub(crate) fn core(&self) -> &Arc<Core> {
        &self.core
    }

    /// From now on each snapshot of a resource of `kind` carries the newest entry of each edge
    /// `edges` names for it ([`Snapshot::entries`]): what a reader needs that the rows do not hold.
    pub fn carry(&self, kind: KindCode, edges: Arc<CarriedEdges>) {
        self.core.carriers.write().unwrap_or_else(PoisonError::into_inner).edges.insert(kind, edges);
    }

    /// See [`crate::stream::Service::carry_receipts`].
    pub fn carry_receipts(&self, kind: KindCode, needed: Arc<NeedsReceipts>) {
        self.core.carriers.write().unwrap_or_else(PoisonError::into_inner).receipts.insert(kind, needed);
    }

    /// Reads up to `limit` rows of the log projection `name` (`<root>.log`) of every home this store
    /// holds, in `order`, from the start or from an earlier read's [`TableRead::next`]. The filter is
    /// checked against the projection's readable description ([`flotilla_schema::Table::filterable`]).
    /// Entries past the page are read only to find a page's worth `filter` keeps.
    pub fn log_read(
        &self,
        name: &str,
        order: LogOrder,
        from: Option<&Positions>,
        filter: Option<&rigging_condition::Checked<rigging_condition::Condition>>,
        limit: usize,
    ) -> Result<TableRead, StoreError> {
        let state = self.core.published();
        table_read::read_log(&View::of(&self.core, &state), &self.core.kinds, name, order, from, filter, limit)
    }

    /// The last position of every home's log: where a [`log_read`](Self::log_read) begun now reads to.
    pub fn log_positions(&self) -> Positions {
        let state = self.core.published();
        table_read::positions(&View::of(&self.core, &state))
    }

    /// What was written to the log projection `name` after the positions `at`, a page at a time.
    pub fn log_since(
        &self,
        name: &str,
        at: &Positions,
        filter: Option<&rigging_condition::Checked<rigging_condition::Condition>>,
    ) -> Result<LogSince, StoreError> {
        let state = self.core.published();
        table_read::log_since(&View::of(&self.core, &state), &self.core.kinds, name, at, filter)
    }

    /// Counts of observed state transitions, scoped to one registered kind and home.
    pub fn observed_edges(&self, kind: &str, home: Option<&str>, name: Option<&str>) -> Result<Vec<(String, String, u64)>, StoreError> {
        let state = self.core.published();
        table_read::observed(&View::of(&self.core, &state), &self.core.kinds, kind, home, name)
    }

    /// How each log this store holds was started: from which snapshot, and through where.
    pub fn started(&self) -> &[Started] {
        &self.core.started
    }

    /// Takes a snapshot of every log now, whatever has been written since its last, and keeps it as
    /// a due one is: each record read back and compared, and what is on disk checked, before an older
    /// one goes.
    pub fn snapshot_now(&self) -> Result<Vec<Saved>, StoreError> {
        self.core.snapshot(|_| true)
    }

    /// Calls `listener` after each commit to this store, while the caller keeps it alive, as
    /// [`crate::stream::Service::on_commit`] does.
    pub fn on_commit(&self, listener: Weak<CommitListener>) {
        self.core.commits.listen(listener);
    }

    /// Calls `listener` with each home heard from without a write, while the caller keeps it
    /// alive, as [`crate::stream::Service::on_heard`] does.
    pub fn on_heard(&self, listener: Weak<HeardListener>) {
        self.core.heards.listen(listener);
    }

    /// Hears from `home` without a write: raises the heard time of its held watermark in memory,
    /// where every reader of it looks, and tells the heard listeners when it moved. False where
    /// `home` is this one, is not held here yet, or `mark` moves its sequence: those are written.
    pub(crate) fn hear(&mut self, home: &str, mark: Watermark) -> bool {
        if home == self.core.home {
            return false;
        }
        let moved = {
            let mut marks = self.core.watermarks.write().unwrap_or_else(PoisonError::into_inner);
            let Some(held) = marks.get_mut(home).filter(|held| held.home_seq == mark.home_seq) else { return false };
            let moved = mark.applied_through > held.applied_through;
            held.applied_through = held.applied_through.max(mark.applied_through);
            moved
        };
        if moved {
            self.core.heards.heard(home);
        }
        true
    }

    /// Committed local gate input, independent of the store's lock.
    pub fn applied_watermark(&self, home: &str) -> Watermark {
        stream::watermark(&self.core.watermarks, home)
    }

    pub fn home(&self) -> &str {
        &self.core.home
    }

    pub fn kinds(&self) -> &Arc<KindRegistry> {
        &self.core.kinds
    }

    /// The log's file.
    pub fn file(&self) -> &Path {
        self.core.path()
    }

    /// The log under the store, for tests that read what it holds.
    #[doc(hidden)]
    pub fn log(&self) -> &Arc<crate::SqliteLog> {
        &self.core.log
    }

    /// Begins a write; many changes may share it. It works on the state every write queued before it
    /// leaves, holding the turn to write until it commits or is dropped.
    pub fn write(&mut self) -> Result<Write<'_>, StoreError> {
        let mut permit = self.permit.take().unwrap_or_else(|| self.core.take_turn());
        permit.wrote = true;
        let (state, base) = self.core.base();
        Ok(Write { core: Arc::clone(&self.core), store: self, permit: Some(permit), base, draft: Draft::on(state) })
    }

    /// A read of the store as of the last write reported done. One made while holding the turn to
    /// write waits first for the writes still being flushed.
    pub fn read(&mut self) -> Result<Read<'_>, StoreError> {
        if self.holds && self.permit.is_none() {
            self.permit = Some(self.core.take_turn());
        }
        if self.permit.is_some() {
            self.core.drain();
        }
        Ok(Read { core: &self.core, state: self.core.published() })
    }
}

/// The reads of homes' logs a follower makes: served by a read, and by a write, which sees what it
/// has written.
pub trait LogReads {
    /// The home this store writes as.
    fn home(&self) -> &str;
    /// The highest sequence of `home` held; 0 when none.
    fn last_sequence(&mut self, home: &str) -> Result<u64, StoreError>;
    /// The highest sequence of `home` whose entries may be gone.
    fn resume_floor(&mut self, home: &str) -> Result<u64, StoreError>;
    /// `home`'s events after `after`, in its order.
    fn changes_since(&mut self, home: &str, after: u64, limit: u32) -> Result<Vec<Event>, StoreError>;
    /// The sequences of `home`'s changes above `after` and below `before`.
    fn change_seqs(&mut self, home: &str, after: u64, before: u64) -> Result<Vec<u64>, StoreError>;
}

macro_rules! log_reads {
    ($reader:ident) => {
        impl LogReads for $reader<'_> {
            fn home(&self) -> &str {
                &self.core.home
            }
            fn last_sequence(&mut self, home: &str) -> Result<u64, StoreError> {
                $reader::last_sequence(self, home)
            }
            fn resume_floor(&mut self, home: &str) -> Result<u64, StoreError> {
                self.view().resume_floor(home)
            }
            fn changes_since(&mut self, home: &str, after: u64, limit: u32) -> Result<Vec<Event>, StoreError> {
                $reader::changes_since(self, home, after, limit)
            }
            fn change_seqs(&mut self, home: &str, after: u64, before: u64) -> Result<Vec<u64>, StoreError> {
                self.view().change_seqs(home, after, before)
            }
        }
    };
}
log_reads!(Read);
log_reads!(Write);

/// What a read or a write reads: a state, the log under it, and what the write has not queued yet.
#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    pub(crate) core: &'a Core,
    pub(crate) state: &'a MemoryState,
    draft: Option<&'a Draft>,
}

impl<'a> View<'a> {
    pub(crate) fn of(core: &'a Core, state: &'a MemoryState) -> View<'a> {
        View { core, state, draft: None }
    }

    /// The log, holding all this view was made on: a write waits for those still being flushed, and
    /// is refused when one of them failed.
    fn log(&self) -> Result<&'a crate::SqliteLog, StoreError> {
        match self.draft.is_none() || self.core.drain() {
            true => Ok(&self.core.log),
            false => Err(StoreError::Superseded),
        }
    }

    pub(crate) fn sql(&self, kind: KindCode) -> Result<&'a KindSql, StoreError> {
        self.state.schema.codec.tables().get(&kind).ok_or(StoreError::UnknownKind { code: kind })
    }

    pub(crate) fn home(&self) -> &'a str {
        &self.core.home
    }

    /// The log a read reads: what it holds is on disk.
    pub(crate) fn entries(&self) -> &'a crate::SqliteLog {
        &self.core.log
    }

    /// The entries this write has not queued yet, in order.
    fn drafted(&self) -> impl DoubleEndedIterator<Item = &'a Entry> {
        self.draft.into_iter().flat_map(|draft| draft.steps.iter()).filter_map(|step| match step {
            Drafted::Entry(entry) | Drafted::Carried(entry) => Some(entry),
            _ => None,
        })
    }

    /// The bytes of `hashes`, each from this write, one still being flushed, or the log.
    pub(crate) fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, StoreError> {
        let mut held = BTreeMap::new();
        let mut wanted = Vec::new();
        for hash in hashes {
            let near = self.draft.and_then(|draft| draft.documents.get(hash).cloned()).or_else(|| self.core.waiting_document(hash));
            match near {
                Some(bytes) => drop(held.insert(*hash, bytes.to_vec())),
                None => wanted.push(*hash),
            }
        }
        if !wanted.is_empty() {
            held.extend(EntryLog::documents(&*self.core.log, &wanted)?);
        }
        match hashes.iter().find(|hash| !held.contains_key(hash)) {
            Some(hash) => Err(DecodeError::MissingObject { hash: *hash }.into()),
            None => Ok(held),
        }
    }

    /// `entries`, each with its documents.
    fn whole(&self, entries: Vec<Logged>) -> Result<Vec<Entry>, StoreError> {
        let hashes: BTreeSet<Hash> = entries.iter().flat_map(|logged| logged.documents.iter().copied()).collect();
        let documents = self.documents(&hashes.into_iter().collect::<Vec<_>>())?;
        let whole = |logged: Logged| match logged.documents.is_empty() {
            true => Ok(logged.entry),
            false => logged.with_documents(&documents).ok_or(StoreError::Superseded),
        };
        entries.into_iter().map(whole).collect()
    }

    /// The events of `entries`, each with its documents.
    fn events(&self, entries: Vec<Logged>) -> Result<Vec<Event>, StoreError> {
        let event = |entry| match entry {
            Entry::Event(event) => Some(event),
            Entry::Change(_) => None,
        };
        Ok(self.whole(entries)?.into_iter().filter_map(event).collect())
    }

    pub(crate) fn last_sequence(&self, home: &str) -> u64 {
        self.state.through(home)
    }

    pub(crate) fn resume_floor(&self, home: &str) -> Result<u64, StoreError> {
        Ok(self.log()?.info(home)?.map_or(0, |info| info.floor.saturating_sub(1)))
    }

    /// `home`'s entries after `after`, in order: at most `limit`, and none past what this view holds.
    pub(crate) fn entries_after(&self, home: &str, after: u64, limit: u32) -> Result<Vec<Logged>, StoreError> {
        let through = self.last_sequence(home);
        if after >= through {
            return Ok(Vec::new());
        }
        let page = PageLimit { entries: limit, bytes: self.core.options.change_page_bytes };
        let mut entries = self.log()?.read(home, after.saturating_add(1), page)?.entries;
        entries.retain(|logged| logged.position() <= through);
        if (entries.len() as u64) < u64::from(limit) {
            let last = entries.last().map_or(after, Logged::position);
            let more = self.drafted().filter(|entry| entry.log() == home && entry.position() > last);
            entries.extend(more.take(limit as usize - entries.len()).cloned().map(|entry| Logged { entry, documents: Vec::new() }));
        }
        Ok(entries)
    }

    fn changes_since(&self, home: &str, after: u64, limit: u32) -> Result<Vec<Event>, StoreError> {
        let limit = page_limit(limit)?;
        let mut cursor = after;
        let mut events: Vec<Event> = Vec::new();
        let mut used = 0usize;
        // Changes take sequences too, so a page of entries may hold few events, or none.
        while events.len() < limit as usize && (events.is_empty() || used < self.core.options.change_page_bytes) {
            let entries = self.entries_after(home, cursor, limit)?;
            let Some(last) = entries.last().map(Logged::position) else { break };
            cursor = last;
            for event in self.events(entries)? {
                used = used.saturating_add(weight(&event));
                if !events.is_empty() && used > self.core.options.change_page_bytes {
                    return Ok(events);
                }
                events.push(event);
            }
        }
        events.truncate(limit as usize);
        Ok(events)
    }

    /// [`Self::changes_since`], the documents of its entries left in the log.
    fn bare_changes_since(&self, home: &str, after: u64, limit: u32) -> Result<Vec<Event>, StoreError> {
        let limit = page_limit(limit)?;
        let mut cursor = after;
        loop {
            let entries = self.entries_after(home, cursor, limit)?;
            let Some(last) = entries.last().map(Logged::position) else { return Ok(Vec::new()) };
            cursor = last;
            let events = entries.into_iter().filter_map(|logged| match logged.entry {
                Entry::Event(event) => Some(event),
                Entry::Change(_) => None,
            });
            let events: Vec<Event> = events.collect();
            if !events.is_empty() {
                return Ok(events);
            }
        }
    }

    fn change_seqs(&self, home: &str, after: u64, before: u64) -> Result<Vec<u64>, StoreError> {
        let through = self.last_sequence(home).min(before.saturating_sub(1));
        let (mut cursor, mut seqs) = (after, Vec::new());
        while cursor < through {
            let entries = u32::try_from(before - cursor - 1).unwrap_or(u32::MAX).min(crate::MAX_PAGE);
            let (page, from) = (PageLimit { entries, bytes: self.core.options.change_page_bytes }, cursor + 1);
            let read = self.log()?.lend_page(home, from, page, |lent| {
                cursor = lent.position();
                if lent.what() == What::Change && cursor <= through {
                    seqs.push(cursor);
                }
            })?;
            if read == 0 {
                break;
            }
        }
        let drafted = self.drafted().filter(|entry| entry.log() == home && entry.what() == What::Change);
        seqs.extend(drafted.map(Entry::position).filter(|at| (cursor + 1..=through).contains(at)));
        Ok(seqs)
    }

    /// The entry at `position` of `home`'s log.
    fn entry(&self, home: &str, position: u64) -> Result<Option<Logged>, StoreError> {
        if let Some(entry) = self.drafted().find(|entry| entry.log() == home && entry.position() == position) {
            return Ok(Some(Logged { entry: entry.clone(), documents: Vec::new() }));
        }
        Ok(self.log()?.entry(home, position)?)
    }

    /// The change `seq` homed at `home`.
    pub(crate) fn change(&self, home: &str, seq: u64) -> Result<Option<Arc<ChangeHeader>>, StoreError> {
        if let Some(change) = self.state.recent_change(home, seq) {
            return Ok(Some(Arc::clone(change)));
        }
        match self.entry(home, seq)?.map(|logged| logged.entry) {
            Some(Entry::Change(change)) => Ok(Some(Arc::new(change))),
            _ => Ok(None),
        }
    }

    /// A page of `identity`'s entries, each this view holds, from the newest expunge of the name on.
    pub(crate) fn history(&self, identity: Named<'_>, after: u64, limit: u32, only: Option<What>) -> Result<Vec<Logged>, StoreError> {
        let through = self.last_sequence(identity.home);
        let log = self.log()?;
        let named = History::of(identity.home, identity.kind.as_str(), identity.name, limit);
        // A name can be used again once its record is expunged; the earlier record's entries are
        // not this one's. One before the page changes nothing in it, and is not looked for.
        let next = after.saturating_add(1);
        let expunged = log.first_of(named.only(What::Expunge).newest_first().down_to(next))?;
        let from = after.max(expunged.map_or(0, |(position, _)| position)).saturating_add(1);
        let page = History { only, ..named.from(from) };
        let mut entries = log.history(page)?;
        entries.retain(|logged| logged.position() <= through);
        let last = entries.last().map_or(from - 1, Logged::position);
        let wanted = (limit as usize).saturating_sub(entries.len());
        let more = self.drafted().filter(|entry| {
            entry.log() == identity.home
                && entry.record() == Some((identity.kind.as_str(), identity.name))
                && entry.position() > last
                && only.is_none_or(|what| entry.what() == what)
        });
        entries.extend(more.take(wanted).cloned().map(|entry| Logged { entry, documents: Vec::new() }));
        Ok(entries)
    }

    fn changes(&self, id: ResourceId, after: u64, limit: u32) -> Result<Vec<Event>, StoreError> {
        let limit = page_limit(limit)?;
        let Some(identity) = self.state.identity(id) else { return Ok(Vec::new()) };
        let entries = self.history(identity, after, limit, None)?;
        let mut events: Vec<Event> = Vec::new();
        let mut used = 0usize;
        // Documents are read a few entries at a time, so a page stops near its bytes.
        for some in entries.chunks(64) {
            for event in self.events(some.to_vec())? {
                used = used.saturating_add(weight(&event));
                if !events.is_empty() && used > self.core.options.change_page_bytes {
                    return Ok(events);
                }
                events.push(event);
            }
        }
        Ok(events)
    }

    /// The newest entry of `edge` that the record `id` took.
    fn last_edge(&self, id: ResourceId, edge: &Code) -> Result<Option<Event>, StoreError> {
        let Some(identity) = self.state.identity(id) else { return Ok(None) };
        let is = |entry: &Entry| matches!(entry, Entry::Event(event) if matches!(&event.cause, Cause::Edge { edge: taken, .. } if taken == edge));
        let named = (identity.kind.as_str(), identity.name);
        if let Some(entry) = self.drafted().rev().find(|entry| entry.log() == identity.home && entry.record() == Some(named) && is(entry)) {
            return Ok(self.events(vec![Logged { entry: entry.clone(), documents: Vec::new() }])?.pop());
        }
        let log = self.log()?;
        let mut page = History { limit: 32, ..History::of(identity.home, named.0, named.1, 32).newest_first() };
        page.from = self.last_sequence(identity.home);
        loop {
            let entries = log.history(page)?;
            let Some(oldest) = entries.last().map(Logged::position) else { return Ok(None) };
            for logged in entries {
                match &logged.entry {
                    entry if is(entry) => return Ok(self.events(vec![logged])?.pop()),
                    // An earlier record of the name.
                    entry if entry.what() == What::Expunge => return Ok(None),
                    _ => {}
                }
            }
            if oldest == 0 {
                return Ok(None);
            }
            page.from = oldest - 1;
        }
    }

    /// The entries record `id` wrote about others, in order.
    fn written_about(&self, id: ResourceId) -> Result<Vec<Event>, StoreError> {
        let Some(identity) = self.state.identity(id) else { return Ok(Vec::new()) };
        let (mut after, mut written) = (0, Vec::new());
        loop {
            let entries = self.history(identity, after, 1024, Some(What::Edge))?;
            let Some(last) = entries.last().map(Logged::position) else { return Ok(written) };
            after = last;
            written.extend(self.events(entries.into_iter().filter(|logged| logged.entry.about().is_some()).collect())?);
        }
    }

    /// Entries about record `id`, in time order.
    fn about(&self, id: ResourceId, after: Option<&AboutCursor>, limit: u32) -> Result<AboutPage, StoreError> {
        let limit = page_limit(limit)? as usize;
        let empty = AboutPage { events: Vec::new(), next: None };
        let Some(identity) = self.state.identity(id) else { return Ok(empty) };
        let about = flotilla_schema::engine::about_text(&identity.identity());
        let log = self.log()?;
        let mut found: Vec<Logged> = Vec::new();
        loop {
            let after = found.last().map(|logged| (logged.entry.log().to_owned(), logged.position()));
            let page = log.about(&about, after.as_ref().map(|(home, at)| (home.as_str(), *at)), 1024)?;
            if page.is_empty() {
                break;
            }
            found.extend(page);
        }
        found.retain(|logged| logged.position() <= self.last_sequence(logged.entry.log()));
        let drafted = self.drafted().filter(|entry| entry.about().as_deref() == Some(&about));
        found.extend(drafted.cloned().map(|entry| Logged { entry, documents: Vec::new() }));
        let mut placed = Vec::with_capacity(found.len());
        for logged in found {
            let Entry::Event(event) = &logged.entry else { continue };
            let (home, seq) = (event.home.clone(), event.home_seq);
            let at =
                self.change(&home, event.change)?.ok_or_else(|| StoreError::MissingChange { home: home.clone(), seq: event.change })?.at;
            placed.push((AboutCursor { at, home, seq }, logged));
        }
        placed.sort_by(|(left, _), (right, _)| left.cmp(right));
        placed.retain(|(at, _)| after.is_none_or(|after| at > after));
        let full = placed.len() >= limit;
        placed.truncate(limit);
        let next = placed.last().filter(|_| full).map(|(at, _)| at.clone());
        Ok(AboutPage { events: self.events(placed.into_iter().map(|(_, logged)| logged).collect())?, next })
    }

    /// Whether `identity`'s newest entry here is its expunge.
    fn expunged(&self, identity: &Identity) -> Result<bool, StoreError> {
        if self.state.find(identity).id().is_some() {
            return Ok(false);
        }
        let named = (identity.kind.as_str(), identity.name.as_str());
        if let Some(entry) = self.drafted().rev().find(|entry| entry.log() == identity.home && entry.record() == Some(named)) {
            return Ok(entry.what() == What::Expunge);
        }
        let mut page = History::of(&identity.home, named.0, named.1, 1).newest_first();
        page.from = self.last_sequence(&identity.home);
        Ok(self.log()?.first_of(page)?.is_some_and(|(_, what)| what == What::Expunge))
    }

    /// The position of the change that last wrote the record at `placed`: a record read from a
    /// snapshot does not say, so its newest entry does. Where that entry is not held either, the
    /// entry's own position stands for it, which no change has.
    fn cause_seq(&self, identity: Named<'_>, placed: &Placed) -> Result<u64, StoreError> {
        if let Some(seq) = placed.change.get() {
            return Ok(*seq);
        }
        let position = placed.position;
        let mut seq = position;
        self.log()?.lend_entry(identity.home, position, |lent| match lent {
            Lent::Event(event) if event.name == identity.name && event.kind == identity.kind => seq = event.change,
            _ => {}
        })?;
        Ok(*placed.change.get_or_init(|| seq))
    }

    /// The change of resource `id`'s newest entry: why it is as it is.
    pub(crate) fn last_change(&self, id: ResourceId) -> Result<Option<ChangeHeader>, StoreError> {
        let Some(identity) = self.state.identity(id) else { return Ok(None) };
        match self.state.find(identity) {
            Found::Held(placed) => match placed.flat.why() {
                Some(Why { writer, at, items, by }) => {
                    let seq = self.cause_seq(identity, placed)?;
                    Ok(Some(ChangeHeader { home: identity.home.to_owned(), seq, writer, at, items, by }))
                }
                None => Ok(None),
            },
            Found::Gone(gone) => match self.entry(identity.home, gone.position)?.map(|logged| logged.entry) {
                Some(Entry::Event(event)) => Ok(self.change(&event.home, event.change)?.map(|change| (*change).clone())),
                _ => Ok(None),
            },
            Found::Unknown => Ok(None),
        }
    }

    fn created(&self, id: ResourceId) -> Result<Option<CreatedAt>, StoreError> {
        let Some(identity) = self.state.identity(id) else { return Ok(None) };
        if let Found::Held(placed) = self.state.find(identity) {
            return Ok(placed.created);
        }
        let created = self.history(identity, 0, crate::MAX_PAGE, Some(What::Create))?.pop();
        let Some(Entry::Event(event)) = created.map(|logged| logged.entry) else { return Ok(None) };
        match event.effect.created {
            Some(created) => Ok(Some(created)),
            None => Ok(self.change(&event.home, event.change)?.map(|change| CreatedAt::from(change.at))),
        }
    }

    fn load<K: Kind>(&self, id: ResourceId) -> Result<Option<Loaded<K>>, StoreError> {
        let Some((identity, placed)) = self.state.placed(id) else { return Ok(None) };
        if identity.kind != K::CODE {
            return Err(StoreError::WrongKind { id, expected: K::CODE, found: identity.kind });
        }
        if placed.unread(self.state.schema.codec.closed(identity.kind)) {
            return Err(StoreError::Unread { kind: identity.kind, name: identity.name.to_owned() });
        }
        match Decoder::decode::<K>(self.rows(placed)?) {
            Ok(value) => Ok(Some(Loaded {
                id,
                name: identity.name.to_owned(),
                home: identity.home.to_owned(),
                version: placed.position,
                value: value.with_identity(identity.name, placed.position),
            })),
            Err(reason) => {
                Err(StoreError::Unreadable { kind: K::KIND.to_owned(), identity: Box::new(identity.identity()), reason: Box::new(reason) })
            }
        }
    }

    /// The record's rows, with the documents they name.
    pub(crate) fn rows(&self, placed: &Placed) -> Result<Rows, StoreError> {
        let mut rows = placed.flat.open();
        let mut named = BTreeSet::new();
        placed.flat.documents(&mut named);
        if !named.is_empty() {
            rows.objects = self.documents(&named.into_iter().collect::<Vec<_>>())?;
        }
        Ok(rows)
    }

    /// The record's rows as a snapshot sends them, without what its readers elsewhere may need.
    fn bare_snapshot(&self, identity: Named<'_>, placed: &Placed) -> Result<Snapshot, StoreError> {
        let unread = placed.unread(self.state.schema.codec.closed(identity.kind));
        Ok(Snapshot {
            kind: identity.kind,
            name: identity.name.to_owned(),
            home: identity.home.to_owned(),
            version: placed.position,
            rows: self.rows(placed)?,
            cause: None,
            created_at: None,
            made_by: By::Nobody,
            entries: Vec::new(),
            receipts: Vec::new(),
            unread,
            tables: Vec::new(),
        })
    }

    /// The record with its cause, creation time and the entries its kind's snapshots carry: what a
    /// snapshot sends, and what a full copy installs.
    pub(crate) fn snapshot(&self, id: ResourceId) -> Result<Option<Snapshot>, StoreError> {
        let Some((identity, placed)) = self.state.placed(id) else { return Ok(None) };
        let mut snapshot = self.bare_snapshot(identity, placed)?;
        snapshot.tables = self.sql(snapshot.kind)?.headers();
        snapshot.cause = self.last_change(id)?;
        snapshot.created_at = placed.created;
        snapshot.made_by = placed.flat.made_by();
        let (edges, needed) = {
            let carried = self.core.carriers.read().unwrap_or_else(PoisonError::into_inner);
            (carried.edges.get(&snapshot.kind).cloned(), carried.receipts.get(&snapshot.kind).cloned())
        };
        if let Some(carried) = edges {
            for edge in carried(&snapshot)? {
                let Some(event) = self.last_edge(id, &edge)? else { continue };
                snapshot.entries.push(self.carried(event)?);
            }
        }
        if let Some(needed) = needed {
            for event in self.written_about(id)? {
                let Some(about) = event.about.as_ref() else { continue };
                if about.home == snapshot.home {
                    let needs = match self.state.find(about) {
                        Found::Held(placed) => needed(&self.bare_snapshot(about.into(), placed)?),
                        _ => false,
                    };
                    if !needs {
                        continue;
                    }
                }
                snapshot.receipts.push(self.carried(event)?);
            }
        }
        Ok(Some(snapshot))
    }

    fn carried(&self, event: Event) -> Result<CarriedEntry, StoreError> {
        let change = self
            .change(&event.home, event.change)?
            .ok_or_else(|| StoreError::MissingChange { home: event.home.clone(), seq: event.change })?;
        Ok(CarriedEntry { event, change: (*change).clone() })
    }

    fn page<K>(&self, query: &IndexQuery<K>, after: Option<&Cursor>, limit: u32) -> Result<Page, StoreError> {
        let limit = page_limit(limit)? as usize;
        let kind = query.kind();
        let eq = query.eq()?;
        self.sql(kind)?;
        let unknown = || StoreError::UnknownIndex { kind, index: query.index().to_owned() };
        let (at, plan) = self.state.schema.plans.find(kind, query.index()).ok_or_else(unknown)?;
        // A leading part of an index's `eq` columns reads it through that prefix.
        if eq.is_empty() && plan.eq > 0 || eq.len() > plan.eq {
            return Err(unknown());
        }
        let from = after.map(|cursor| cursor.place(kind, query.index(), eq)).transpose()?;
        if eq.contains(&Cell::Null) {
            return Ok(Page { ids: Vec::new(), next: None });
        }
        // One row beyond the limit tells whether another page follows.
        let mut rows: Vec<_> = self.state.index_rows(kind, at, eq, from).take(limit + 1).collect();
        let more = rows.len() > limit;
        rows.truncate(limit);
        let next = rows.last().filter(|_| more).map(|(key, id)| Cursor::after(kind, query.index(), eq, key.values(), *id));
        Ok(Page { ids: rows.into_iter().map(|(_, id)| ResourceId(*id)).collect(), next })
    }

    fn integer_index_keys<K>(
        &self,
        query: &IndexQuery<K>,
        home: &str,
        after: i64,
        limit: u32,
    ) -> Result<Vec<(ResourceId, i64)>, StoreError> {
        let limit = page_limit(limit)? as usize;
        let (kind, index) = (query.kind(), query.index().to_owned());
        let eq = query.eq()?;
        self.sql(kind)?;
        let (at, plan) =
            self.state.schema.plans.find(kind, query.index()).ok_or(StoreError::UnknownIndex { kind, index: index.clone() })?;
        if plan.order() != 1 || eq.len() != plan.eq || !plan.integer_order() {
            return Err(StoreError::IntegerIndex { kind, index });
        }
        if eq.contains(&Cell::Null) {
            return Ok(Vec::new());
        }
        let from = eq.iter().map(|cell| Value::from(*cell)).chain([Value::Int(after)]).collect();
        let rows = self.state.index_rows(kind, at, eq, Some((from, i64::MAX)));
        let keys = rows.filter_map(|(key, id)| match key.values().pop() {
            Some(Value::Int(order)) => Some((ResourceId(*id), order)),
            _ => None,
        });
        Ok(keys.filter(|(id, _)| self.state.identity(*id).is_some_and(|identity| identity.home == home)).take(limit).collect())
    }

    fn scan<K: Kind>(&self, home: &str, after: Option<ResourceId>, limit: u32) -> Result<Page<ResourceId>, StoreError> {
        let limit = page_limit(limit)? as usize;
        self.sql(K::CODE)?;
        let (mut after, mut ids) = (after, Vec::new());
        while ids.len() <= limit {
            let page = self.state.ids_after(home, K::CODE, after, limit + 1);
            let Some(last) = page.last().copied() else { break };
            after = Some(last);
            ids.extend(page.into_iter().filter(|id| self.state.placed(*id).is_some()));
        }
        let more = ids.len() > limit;
        ids.truncate(limit);
        let next = ids.last().copied().filter(|_| more);
        Ok(Page { ids, next })
    }
}

/// An event's own bytes, as a page of them is measured.
fn weight(event: &Event) -> usize {
    let objects: usize = event.effect.objects.values().map(Vec::len).sum();
    objects + event.arguments.as_ref().map_or(0, Vec::len) + event.effect.changes.len() * 64
}

fn count_read(core: &Core, code: KindCode, shape: Option<ReadShape>, rows: usize) {
    let kind = core.kinds.get(code).map_or(code.as_str(), |set| set.kind.as_str());
    if let Some(shape) = shape {
        reads::read(kind, shape);
    }
    reads::rows(kind, rows);
}

/// A consistent read of the store, as of the last write done when it began: later writes do not
/// move what it reads.
pub struct Read<'s> {
    core: &'s Core,
    state: MemoryState,
}

impl DocumentSource for Read<'_> {
    fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, String> {
        self.view().documents(hashes).map_err(|error| error.to_string())
    }
}

impl<'s> Read<'s> {
    /// A read of `state`, which `core` published.
    pub(crate) fn of(core: &'s Core, state: MemoryState) -> Read<'s> {
        Read { core, state }
    }
}

impl Read<'_> {
    /// The state read in place: see [`flotilla_schema::read`].
    pub fn in_place(&self) -> MemoryReading<'_> {
        self.state.reading(self)
    }

    pub(crate) fn view(&self) -> View<'_> {
        View::of(self.core, &self.state)
    }

    pub fn home(&self) -> &str {
        &self.core.home
    }

    /// How far `home`'s log is held here, and when it was last heard from.
    pub fn watermark(&mut self, home: &str) -> Result<Watermark, StoreError> {
        Ok(stream::watermark(&self.core.watermarks, home))
    }

    /// The highest sequence of `home` whose entries may be gone: a follower behind it gets a
    /// snapshot.
    pub fn resume_floor(&self, home: &str) -> Result<u64, StoreError> {
        self.view().resume_floor(home)
    }

    /// What `home` wrote about its records of `kinds` after `after`, through `through`, in its
    /// order. An expunge is left out where the record's delete is no longer after the cursor to be
    /// read: the reader passed it, and the expunge changes nothing it can see.
    pub fn written(&self, home: &str, kinds: &[KindCode], after: u64, through: u64) -> Result<Vec<Written>, StoreError> {
        let mut written = self.core.log.written(home, kinds, after, through)?;
        let mut seen = BTreeSet::new();
        // An expunge whose record has no earlier entry here: its delete is at or before the cursor,
        // or was removed with the record's other entries, which raised the floor past the cursor.
        let mut alone = BTreeSet::new();
        for entry in &written {
            if seen.insert((entry.kind, entry.name.as_str())) && entry.what == What::Expunge {
                alone.insert(entry.position);
            }
        }
        // The floor is read after the entries: entries removed between the two reads raised it.
        if !alone.is_empty() && after >= self.view().resume_floor(home)? {
            written.retain(|entry| !alone.contains(&entry.position));
        }
        Ok(written)
    }

    /// `home`'s entries after `after`, in its order, without their documents; at most `limit`.
    pub(crate) fn entries_after(&self, home: &str, after: u64, limit: u32) -> Result<Vec<Logged>, StoreError> {
        self.view().entries_after(home, after, limit)
    }

    /// `entries` with their documents.
    pub(crate) fn whole(&self, entries: Vec<Logged>) -> Result<Vec<Entry>, StoreError> {
        self.view().whole(entries)
    }

    /// Up to `limit` of `home`'s resources of `kind` after `after`, deleted ones included, in the
    /// order this store first held them.
    pub fn identity_page(
        &mut self,
        home: &str,
        kind: KindCode,
        after: Option<ResourceId>,
        limit: u32,
    ) -> Result<Vec<ResourceId>, StoreError> {
        Ok(self.state.ids_after(home, kind, after, page_limit(limit)? as usize))
    }

    /// A resource's identity and the sequence of its last entry.
    pub fn identity(&mut self, id: ResourceId) -> Result<Option<(Identity, u64)>, StoreError> {
        Ok(self.state.identity(id).map(|identity| (identity.identity(), self.state.find(identity).position())))
    }

    /// The next of `home`'s entries after `after`, in its order, their documents left in the log: at
    /// most `limit`, and none only when there are none left.
    pub fn bare_changes_since(&mut self, home: &str, after: u64, limit: u32) -> Result<Vec<Event>, StoreError> {
        self.view().bare_changes_since(home, after, limit)
    }

    /// The document `hash` names, which some entry or record here does.
    pub fn document(&self, hash: &Hash) -> Result<Vec<u8>, StoreError> {
        self.view().documents(&[*hash])?.remove(hash).ok_or_else(|| DecodeError::MissingObject { hash: *hash }.into())
    }

    /// Every entry `id` wrote about another resource, in order: the receipts it holds.
    pub fn written_about(&mut self, id: ResourceId) -> Result<Vec<Event>, StoreError> {
        self.view().written_about(id)
    }

    /// The changes `events` belong to, once each, in the events' order.
    pub fn changes_of(&mut self, events: &[Event]) -> Result<Vec<ChangeHeader>, StoreError> {
        let mut seen = BTreeSet::new();
        let mut changes = Vec::new();
        for event in events {
            if seen.insert((event.home.clone(), event.change)) {
                let missing = || StoreError::MissingChange { home: event.home.clone(), seq: event.change };
                changes.push(self.change(&event.home, event.change)?.ok_or_else(missing)?);
            }
        }
        Ok(changes)
    }

    /// The change of the resource's newest entry: why it is as it is.
    pub fn last_change(&mut self, id: ResourceId) -> Result<Option<ChangeHeader>, StoreError> {
        self.view().last_change(id)
    }

    /// When the resource was created at its home, if this store knows.
    pub fn created(&mut self, id: ResourceId) -> Result<Option<CreatedAt>, StoreError> {
        self.view().created(id)
    }

    /// When the resource was created at its home; refused when this store does not know.
    pub fn creation_time(&mut self, id: ResourceId) -> Result<CreatedAt, StoreError> {
        match self.view().created(id)? {
            Some(created) => Ok(created),
            None => {
                let identity = self.state.identity(id).ok_or(StoreError::NotFound { id })?;
                Err(StoreError::NotCreated { identity: identity.identity() })
            }
        }
    }

    /// Whether `identity` was expunged here: its newest entry is its expunge.
    pub fn expunged(&mut self, identity: &Identity) -> Result<bool, StoreError> {
        self.view().expunged(identity)
    }

    /// One home's keys of a single-integer-order index above the exclusive `after`, ascending.
    pub fn integer_index_keys<K>(
        &mut self,
        query: &IndexQuery<K>,
        home: &str,
        after: i64,
        limit: u32,
    ) -> Result<Vec<(ResourceId, i64)>, StoreError> {
        let keys = self.view().integer_index_keys(query, home, after, limit)?;
        // Paged by a bound, not a cursor: each call counts as a read.
        count_read(self.core, query.kind(), Some(ReadShape::Index), keys.len());
        Ok(keys)
    }

    /// The sequences of `home`'s changes above `after` and below `before`.
    pub fn change_seqs(&mut self, home: &str, after: u64, before: u64) -> Result<Vec<u64>, StoreError> {
        self.view().change_seqs(home, after, before)
    }
}

/// The reads a [`Read`] and a [`Write`] both make: a write's see what it has written.
macro_rules! shared_reads {
    ($reader:ident) => {
        impl $reader<'_> {
            /// The local id of a resource held here, or deleted and not yet expunged.
            pub fn resolve(&mut self, kind: KindCode, name: &str, home: &str) -> Result<Option<ResourceId>, StoreError> {
                let id = self.view().state.find_at(home, kind, name).id();
                count_read(&self.core, kind, Some(ReadShape::Keyed), usize::from(id.is_some()));
                Ok(id)
            }

            /// Every home's resource of `kind` named `name`, by home.
            pub fn resolve_named(&mut self, kind: KindCode, name: &str) -> Result<Vec<ResourceId>, StoreError> {
                let state = self.view().state;
                let ids: Vec<ResourceId> = state.log_names().filter_map(|home| state.find_at(home, kind, name).id()).collect();
                count_read(&self.core, kind, Some(ReadShape::Keyed), ids.len());
                Ok(ids)
            }

            /// The version of a resource of `kind`; none once it is deleted.
            pub fn version(&mut self, kind: KindCode, id: ResourceId) -> Result<Option<u64>, StoreError> {
                let view = self.view();
                view.sql(kind)?;
                Ok(view.state.placed(id).filter(|(identity, _)| identity.kind == kind).map(|(_, placed)| placed.position))
            }

            /// The kind registered under `code`.
            pub fn kind_name(&self, code: KindCode) -> Option<&str> {
                self.core.kinds.iter().find(|set| set.code == code).map(|set| set.kind.as_str())
            }

            /// The resource decoded; none once it is deleted.
            pub fn load<K: Kind>(&mut self, id: ResourceId) -> Result<Option<Loaded<K>>, StoreError> {
                let loaded = self.view().load(id)?;
                if loaded.is_some() {
                    reads::decoded(K::KIND, 1);
                }
                Ok(loaded)
            }

            /// The resource as a snapshot sends it.
            pub fn load_snapshot(&mut self, id: ResourceId) -> Result<Option<Snapshot>, StoreError> {
                self.view().snapshot(id)
            }

            /// The resource's entries after `after`, in order. A page ends at `limit` entries or at
            /// [`MAX_CHANGES_PAGE_BYTES`], always after at least one.
            pub fn changes(&mut self, id: ResourceId, after: u64, limit: u32) -> Result<Vec<Event>, StoreError> {
                self.view().changes(id, after, limit)
            }

            /// `home`'s entries after `after`, in its order; bounded as [`Self::changes`]. Empty only
            /// when there are none left.
            pub fn changes_since(&mut self, home: &str, after: u64, limit: u32) -> Result<Vec<Event>, StoreError> {
                self.view().changes_since(home, after, limit)
            }

            /// Entries about resource `id`, from every home, in time order: its receipts.
            pub fn about(&mut self, id: ResourceId, after: Option<&AboutCursor>, limit: u32) -> Result<AboutPage, StoreError> {
                self.view().about(id, after, limit)
            }

            /// The resource's newest entry of `edge`.
            pub fn last_edge(&mut self, id: ResourceId, edge: &Code) -> Result<Option<Event>, StoreError> {
                self.view().last_edge(id, edge)
            }

            /// The change `seq` homed at `home`.
            pub fn change(&mut self, home: &str, seq: u64) -> Result<Option<ChangeHeader>, StoreError> {
                Ok(self.view().change(home, seq)?.map(|change| (*change).clone()))
            }

            /// This home's newest change naming `record` as an item.
            pub fn latest_own_change_naming(&mut self, record: &Identity) -> Result<Option<ChangeHeader>, StoreError> {
                Ok(self.view().state.naming(record))
            }

            /// The highest sequence taken (this home) or held (another home) for `home`; 0 when none.
            pub fn last_sequence(&mut self, home: &str) -> Result<u64, StoreError> {
                Ok(self.view().last_sequence(home))
            }

            /// One page of a declared index query, in its order.
            pub fn page<K>(&mut self, query: &IndexQuery<K>, after: Option<&Cursor>, limit: u32) -> Result<Page, StoreError> {
                let page = self.view().page(query, after, limit)?;
                count_read(&self.core, query.kind(), after.is_none().then_some(ReadShape::Index), page.ids.len());
                Ok(page)
            }

            /// Every resource of `K` homed at `home`, a page at a time: the startup scan.
            pub fn scan<K: Kind>(&mut self, home: &str, after: Option<ResourceId>, limit: u32) -> Result<Page<ResourceId>, StoreError> {
                let page = self.view().scan::<K>(home, after, limit)?;
                reads::rows(K::KIND, page.ids.len());
                if after.is_none() {
                    reads::read(K::KIND, ReadShape::WholeKind);
                }
                Ok(page)
            }
        }
    };
}
shared_reads!(Read);
shared_reads!(Write);

/// One thing a write does to the logs, in the order it did it.
#[derive(Clone)]
enum Drafted {
    /// The next entry of its log.
    Entry(Entry),
    /// An entry of a followed log from before its next.
    Carried(Entry),
    Replaced(Box<FullCopy>),
    Heard {
        log: String,
        at: Timestamp,
    },
    Forgotten(String),
}

/// What a write has made and not yet committed.
struct Draft {
    state: MemoryState,
    steps: Vec<Drafted>,
    documents: imbl::HashMap<Hash, Arc<[u8]>>,
    told: Told,
    copying: Option<Copying>,
}

/// A full copy of a followed host's log, as it arrives.
struct Copying {
    home: String,
    kinds: BTreeMap<KindCode, SnapshotDocument>,
    documents: BTreeMap<Hash, Vec<u8>>,
    /// Entries the copied records need beside their rows, and their changes, by position.
    carried: BTreeMap<u64, Entry>,
    causes: Vec<(KindCode, String, u64)>,
}

impl Draft {
    fn on(state: MemoryState) -> Draft {
        Draft { state, steps: Vec::new(), documents: imbl::HashMap::new(), told: Told::default(), copying: None }
    }
}

/// A write in progress; dropped without [`Write::commit`], nothing of it is kept.
pub struct Write<'s> {
    core: Arc<Core>,
    store: &'s mut Store,
    permit: Option<Permit>,
    base: Base,
    draft: Draft,
}

impl Drop for Write<'_> {
    fn drop(&mut self) {
        // One ended by a commit has given its turn up, and waited, already.
        let Some(permit) = self.permit.take() else { return };
        if self.core.answered(self.base) {
            // The turn goes back to the handle that had it.
            self.store.permit = Some(permit);
        } else {
            // It was refused, or found nothing to do, by a write not yet on disk. Its caller reads
            // next what that write left, so it is told once readers can see it.
            drop(permit);
            self.core.wait_for(self.base);
        }
    }
}

impl Write<'_> {
    pub(crate) fn view(&self) -> View<'_> {
        View { core: &self.core, state: &self.draft.state, draft: Some(&self.draft) }
    }

    pub fn home(&self) -> &str {
        &self.core.home
    }

    /// Makes `op`'s changes, or none of them when it is refused.
    fn guarded<R>(&mut self, op: impl FnOnce(&mut Self) -> Result<R, StoreError>) -> Result<R, StoreError> {
        let before = (self.draft.state.clone(), self.draft.steps.len(), self.draft.documents.clone(), self.draft.told.clone());
        let result = op(self);
        if result.is_err() {
            self.draft.steps.truncate(before.1);
            (self.draft.state, _, self.draft.documents, self.draft.told) = before;
        }
        result
    }

    /// Adds `entry`, the next of its log, to the write.
    fn append(&mut self, entry: Entry, change: Option<&ChangeHeader>) -> Result<(), StoreError> {
        self.draft.state.apply_entry(&entry, change)?;
        self.draft.told.moved.insert(entry.log().to_owned());
        self.keep_documents(&entry);
        self.draft.steps.push(Drafted::Entry(entry));
        Ok(())
    }

    fn keep_documents(&mut self, entry: &Entry) {
        for (hash, bytes) in entry.documents() {
            self.draft.documents.insert(*hash, Arc::from(&**bytes));
        }
    }

    // --- This home's own writes.

    /// Opens a change at this home: who writes, when, and from what. Every write naming it shares it.
    pub fn open_change(&mut self, change: &NewChange) -> Result<ChangeId, StoreError> {
        self.guarded(|write| write.open(change))
    }

    fn open(&mut self, change: &NewChange) -> Result<ChangeId, StoreError> {
        let seq = self.draft.state.through(&self.core.home) + 1;
        let header = ChangeHeader {
            home: self.core.home.clone(),
            seq,
            writer: change.writer.clone(),
            at: change.at,
            items: change.items.clone(),
            by: change.by.clone(),
        };
        self.append(Entry::Change(header.clone()), None)?;
        self.draft.state.note_change(Arc::new(header));
        Ok(ChangeId(seq))
    }

    fn change_id(&mut self, change: InChange<'_>) -> Result<ChangeId, StoreError> {
        match change {
            InChange::Opened(id) => Ok(id),
            InChange::New(change) => self.open(change),
        }
    }

    /// One entry of this home's: `effect` on the record named, whose documents are held already or
    /// carried by it.
    fn record(
        &mut self,
        identity: Identity,
        cause: Cause,
        ChangeId(change): ChangeId,
        (about, arguments): (Option<Identity>, Option<Vec<u8>>),
        effect: Effect,
    ) -> Result<u64, StoreError> {
        // The entry must fit its log: refused here, where the caller can still do otherwise.
        effect.encode()?;
        let view = self.view();
        let header = view.change(&identity.home, change)?;
        let header = header.ok_or_else(|| StoreError::MissingChange { home: identity.home.clone(), seq: change })?;
        let home_seq = view.last_sequence(&identity.home) + 1;
        let prev_seq = self.draft.state.find(&identity).position();
        let kind = identity.kind;
        let event = Event {
            topic: whole_log_topic(),
            kind,
            name: identity.name.clone(),
            home: identity.home.clone(),
            home_seq,
            prev_seq,
            cause,
            change,
            about,
            arguments,
            effect,
        };
        self.append(Entry::Event(event), Some(&header))?;
        if let Found::Held(placed) = self.draft.state.find(&identity) {
            let set = self.core.kinds.get(kind).ok_or(StoreError::UnknownKind { code: kind })?;
            check_rows(set, &placed.flat)?;
        }
        self.draft.told.kinds.insert(kind);
        Ok(home_seq)
    }

    /// The record `id` of kind `K`, which this home writes.
    fn owned<K: Kind>(&self, id: ResourceId) -> Result<Identity, StoreError> {
        let identity = self.draft.state.identity(id).ok_or(StoreError::NotFound { id })?;
        if identity.kind != K::CODE {
            return Err(StoreError::WrongKind { id, expected: K::CODE, found: identity.kind });
        }
        if identity.home != self.core.home {
            return Err(StoreError::NotHome { id, home: identity.home.to_owned() });
        }
        Ok(identity.identity())
    }

    /// Refuses a stamp that is not the record's current version.
    fn current(&self, current: Stamp) -> Result<(), StoreError> {
        match self.draft.state.placed(current.id) {
            None => Err(StoreError::NotFound { id: current.id }),
            Some((_, placed)) if placed.position != current.version => {
                Err(StoreError::Conflict { id: current.id, expected: current.version })
            }
            Some(_) => Ok(()),
        }
    }

    /// Creates resource `name`, homed here. Its creation time is the change's own, unless the change
    /// is opened by this write and carries one.
    pub fn insert<'c, K: Kind>(&mut self, name: &str, value: &K, change: impl Into<InChange<'c>>) -> Result<Stamp, StoreError> {
        let change = change.into();
        let created = match change {
            InChange::New(change) => change.created,
            InChange::Opened(_) => None,
        };
        self.insert_at(name, value, change, created)
    }

    /// [`Write::insert`], created at `created`.
    pub fn insert_created<'c, K: Kind>(
        &mut self,
        name: &str,
        value: &K,
        change: impl Into<InChange<'c>>,
        created: CreatedAt,
    ) -> Result<Stamp, StoreError> {
        self.insert_at(name, value, change.into(), Some(created))
    }

    fn insert_at<K: Kind>(&mut self, name: &str, value: &K, change: InChange<'_>, created: Option<CreatedAt>) -> Result<Stamp, StoreError> {
        let rows = Encoder::encode(value)?;
        self.guarded(|write| {
            let change = write.change_id(change)?;
            let effect = effects::created(write.view().sql(K::CODE)?, rows, created)?;
            let identity = Identity { kind: K::CODE, name: name.to_owned(), home: write.core.home.clone() };
            if let Found::Held(_) = write.draft.state.find(&identity) {
                return Err(StoreError::Exists { kind: K::CODE, name: name.to_owned() });
            }
            let version = write.record(identity.clone(), Cause::Create, change, (None, None), effect)?;
            let id = write.draft.state.find(&identity).id().ok_or(StoreError::Superseded)?;
            Ok(Stamp { id, version })
        })
    }

    /// A spec edit: only what changed between `current` and `next` is written; states, records and
    /// history move only through [`Write::apply_edge`]. An edit that changes nothing takes no
    /// sequence.
    pub fn update<'c, K: Kind>(&mut self, current: &Loaded<K>, next: &K, change: impl Into<InChange<'c>>) -> Result<Stamp, StoreError> {
        let (old, new) = (Encoder::encode(&current.value)?, Encoder::encode(next)?);
        let (current, change) = (current.stamp(), change.into());
        self.guarded(|write| {
            let identity = write.owned::<K>(current.id)?;
            let effect = effects::edited(write.view().sql(K::CODE)?, old, new)?;
            write.current(current)?;
            let Some(effect) = effect else { return Ok(current) };
            // A no-op opens no change: only a write that logs an entry takes a change's sequence.
            let change = write.change_id(change)?;
            let version = write.record(identity, Cause::Edit, change, (None, None), effect)?;
            Ok(Stamp { id: current.id, version })
        })
    }

    /// Moves the resource's version without changing it.
    pub fn touch<'c, K: Kind>(&mut self, current: Stamp, change: impl Into<InChange<'c>>) -> Result<Stamp, StoreError> {
        let change = change.into();
        self.guarded(|write| {
            let identity = write.owned::<K>(current.id)?;
            write.current(current)?;
            let change = write.change_id(change)?;
            let version = write.record(identity, Cause::Edit, change, (None, None), Effect::default())?;
            Ok(Stamp { id: current.id, version })
        })
    }

    /// Deletes the resource: its entries stay until it is expunged.
    pub fn delete<'c, K: Kind>(&mut self, current: Stamp, change: impl Into<InChange<'c>>) -> Result<(), StoreError> {
        let change = change.into();
        self.guarded(|write| {
            let change = write.change_id(change)?;
            let identity = write.owned::<K>(current.id)?;
            write.current(current)?;
            write.record(identity, Cause::Delete, change, (None, None), Effect::default())?;
            Ok(())
        })
    }

    /// Whether another resource's row refers to `identity`, so that its expunge is refused.
    pub fn is_referenced(&self, identity: &Identity) -> bool {
        self.draft.state.is_referenced(identity)
    }

    /// Forgets a deleted resource: its identity goes now, and its earlier entries once no kept
    /// snapshot needs them. The expunge entry stays, and says it was archived.
    pub fn expunge<'c, K: Kind>(&mut self, id: ResourceId, change: impl Into<InChange<'c>>) -> Result<u64, StoreError> {
        let change = change.into();
        self.guarded(|write| {
            let change = write.change_id(change)?;
            let identity = write.owned::<K>(id)?;
            if write.draft.state.placed(id).is_some() {
                return Err(StoreError::Live { id });
            }
            if write.draft.state.is_referenced(&identity) {
                return Err(StoreError::Referenced { id });
            }
            let effect = Effect { expunged: Some(identity.clone()), ..Effect::default() };
            write.record(identity, Cause::Expunge, change, (None, None), effect)
        })
    }

    /// Applies one edge: the state it enters, the fields it sets and the rows it appends.
    pub fn apply_edge<'c, K: Kind>(&mut self, current: Stamp, edge: Edge<K>, change: impl Into<InChange<'c>>) -> Result<Stamp, StoreError> {
        let parts = edge.into_parts();
        let change = change.into();
        self.guarded(|write| {
            let change = write.change_id(change)?;
            let identity = write.owned::<K>(current.id)?;
            let sql = write.view().sql(K::CODE)?;
            effects::check_edge(sql, K::CODE, &parts.event, &parts.from)?;
            // A stale stamp is answered first: the caller re-reads on `Conflict`, which would show
            // whatever else also makes this edge wrong.
            write.current(current)?;
            let event = parts.event.clone();
            let (_, placed) = write.draft.state.placed(current.id).ok_or(StoreError::NotFound { id: current.id })?;
            let effect = effects::edge(sql, current.id, &placed.flat, parts)?;
            write.require_documents(&effect, Some(&placed.flat))?;
            let cause = Cause::Edge { edge: event.edge, from: event.from, to: event.to };
            let version = write.record(identity, cause, change, (event.about, Some(event.arguments)), effect)?;
            Ok(Stamp { id: current.id, version })
        })
    }

    /// Refuses an effect naming a document neither it, the record nor this store holds.
    fn require_documents(&self, effect: &Effect, held: Option<&Flat>) -> Result<(), StoreError> {
        let mut named = BTreeSet::new();
        for change in &effect.changes {
            let values = match change {
                Change::Set { values, .. } | Change::State { values, .. } | Change::Append { values, .. } => values,
                Change::Put { values, .. } => values,
                Change::Remove { .. } => continue,
            };
            named.extend(values.values().filter_map(|value| match value {
                Value::Object(hash) if !effect.objects.contains_key(hash) => Some(*hash),
                _ => None,
            }));
        }
        if named.is_empty() {
            return Ok(());
        }
        let mut near = BTreeSet::new();
        if let Some(held) = held {
            held.documents(&mut near);
        }
        let far: Vec<Hash> = named.into_iter().filter(|hash| !near.contains(hash)).collect();
        match self.view().documents(&far) {
            Err(StoreError::Decode(DecodeError::MissingObject { hash })) => Err(StoreError::MissingObject { hash }),
            Err(error) => Err(error),
            Ok(_) => Ok(()),
        }
    }

    // --- Another home's log, followed.

    /// Records a change homed elsewhere, sent ahead of the entries naming it. One from before this
    /// store's copy of the log is kept beside it and moves nothing.
    pub fn record_change(&mut self, change: &ChangeHeader) -> Result<(), StoreError> {
        self.guarded(|write| {
            write.sequence(&change.home, change.seq)?;
            if change.seq > write.draft.state.through(&change.home) {
                write.follows(&change.home, change.seq)?;
                write.append(Entry::Change(change.clone()), None)?;
                write.draft.state.note_change(Arc::new(change.clone()));
                return Ok(());
            }
            // Sent again, as a stream re-sends a change before an entry naming it: the same change,
            // or the sender's is not the home's.
            let mismatch = || Malformed::ChangeMismatch { home: change.home.clone(), seq: change.seq };
            match write.view().change(&change.home, change.seq)? {
                Some(held) if *held == *change => return Ok(()),
                Some(_) => return Err(mismatch().into()),
                None if write.view().entry(&change.home, change.seq)?.is_some() => return Err(mismatch().into()),
                None => {}
            }
            write.draft.steps.push(Drafted::Carried(Entry::Change(change.clone())));
            write.draft.state.note_change(Arc::new(change.clone()));
            Ok(())
        })
    }

    /// Refuses this home's own log, and a sequence no log has.
    fn sequence(&self, home: &str, home_seq: u64) -> Result<(), StoreError> {
        if home == self.core.home {
            return Err(StoreError::OwnHome { home: home.to_owned() });
        }
        match home_seq > 0 && i64::try_from(home_seq).is_ok() {
            true => Ok(()),
            false => Err(Malformed::Sequence { home_seq }.into()),
        }
    }

    /// Refuses a position that is not the next of `home`'s log here.
    fn follows(&self, home: &str, position: u64) -> Result<(), StoreError> {
        let next = self.draft.state.through(home) + 1;
        match position == next {
            true => Ok(()),
            false => Err(StoreError::Stream(format!("position {position} of {home} is not the next, {next}"))),
        }
    }

    /// Applies an event homed elsewhere, the next of its home's log here: the rows it changes and
    /// its entry. One already applied changes nothing.
    pub fn apply(&mut self, event: &Event) -> Result<Applied, StoreError> {
        self.guarded(|write| {
            let applied = write.apply_event(event)?;
            if !matches!(applied, Applied::Duplicate(_)) {
                write.draft.told.applied.insert(event.kind);
            }
            Ok(applied)
        })
    }

    fn apply_event(&mut self, event: &Event) -> Result<Applied, StoreError> {
        self.sequence(&event.home, event.home_seq)?;
        if let Some((hash, _)) = event.effect.objects.iter().find(|(hash, bytes)| Hash::of(bytes) != **hash) {
            return Err(StoreError::TamperedObject { hash: *hash });
        }
        let identity = event.identity();
        let known = self.draft.state.find(&identity);
        let (id, current) = (known.id(), known.position());
        let live = matches!(known, Found::Held(_));
        let table = self.view().sql(event.kind).ok().map(|sql| sql.tables[0].name.clone());
        if event.home_seq <= self.draft.state.through(&event.home) {
            return self.applied_before(event, &identity, id.filter(|_| event.home_seq <= current));
        }
        self.follows(&event.home, event.home_seq)?;
        let shape = || Malformed::Shape { table: table.clone().unwrap_or_else(|| event.kind.to_string()) };
        let expunge = event.cause == Cause::Expunge;
        // A kind this build does not register holds no records here to compare with.
        if table.is_some() && event.prev_seq != current && (id.is_some() || !expunge) {
            return Err(StoreError::Gap { expected: current, found: event.prev_seq });
        }
        let missing = || StoreError::MissingChange { home: event.home.clone(), seq: event.change };
        let change = self.view().change(&event.home, event.change)?.ok_or_else(missing)?;
        if expunge {
            if event.effect.expunged.as_ref() != Some(&identity) || !event.effect.changes.is_empty() || event.about.is_some() {
                return Err(shape().into());
            }
            if let Some(id) = id {
                if live {
                    return Err(StoreError::Live { id });
                }
                if self.draft.state.is_referenced(&identity) {
                    return Err(StoreError::Referenced { id });
                }
            }
        } else if table.is_some() {
            // An edge's codes are not checked: its home, the record's one writer, judged it, and a
            // later home's edge or label this build does not know reads as unknown.
            if !matches!(event.cause, Cause::Edge { .. })
                && (event.about.is_some() || event.cause == Cause::Delete && !event.effect.changes.is_empty())
            {
                return Err(shape().into());
            }
            if event.cause == Cause::Create && live {
                return Err(StoreError::Exists { kind: identity.kind, name: identity.name });
            }
            if event.cause != Cause::Create && !live {
                return Err(StoreError::NotFound { id: id.unwrap_or(ResourceId(0)) });
            }
            let held = match self.draft.state.find(&identity) {
                Found::Held(placed) => Some(&placed.flat),
                _ => None,
            };
            self.require_documents(&event.effect, held)?;
        }
        event.effect.encode()?;
        self.append(Entry::Event(event.clone()), Some(&change))?;
        if self.draft.state.schema.codec.retired(event.kind.as_str()) {
            // Nothing is held of a retired kind, so nothing waits for a build that knows it.
        } else if table.is_none() {
            let kinds = self.draft.told.unknown.entry(event.home.clone()).or_default();
            kinds.insert(event.kind.to_string());
        } else {
            self.draft.told.kinds.insert(event.kind);
        }
        Ok(match expunge {
            true => Applied::Expunged,
            false => {
                let id = self.draft.state.find(&identity).id().unwrap_or(ResourceId(0));
                Applied::Applied(Stamp { id, version: event.home_seq })
            }
        })
    }

    /// An event at or before what this store holds of its home: one applied already, or the
    /// sender's error. `held` is its record, when that has moved as far.
    fn applied_before(&self, event: &Event, identity: &Identity, held: Option<ResourceId>) -> Result<Applied, StoreError> {
        if let Some(id) = held {
            return Ok(Applied::Duplicate(id));
        }
        let reused = || Malformed::ReusedSequence { home: event.home.clone(), home_seq: event.home_seq };
        let logged = self.view().entry(&event.home, event.home_seq)?.map(|logged| logged.entry);
        match logged {
            Some(Entry::Event(logged)) if logged.identity() == *identity => Ok(match self.view().sql(event.kind) {
                Ok(_) => Applied::AlreadyExpunged,
                Err(_) => Applied::Duplicate(ResourceId(0)),
            }),
            None if self.view().expunged(identity)? => Ok(Applied::AlreadyExpunged),
            _ => Err(reused().into()),
        }
    }

    /// Moves `home`'s watermark: how far its log is applied here, and when it was last heard.
    pub fn advance_watermark(&mut self, home: &str, mark: Watermark) -> Result<(), StoreError> {
        self.guarded(|write| {
            if home == write.core.home {
                return Err(StoreError::OwnHome { home: home.to_owned() });
            }
            let held = write.draft.told.marks.get(home).copied();
            let current = held.unwrap_or_else(|| stream::watermark(&write.core.watermarks, home));
            let last = write.draft.state.through(home);
            // A full copy says anew when its home was heard, by a clock that may have been set back.
            let copied = write.draft.told.copied.contains(home);
            let back = mark.applied_through < current.applied_through;
            if mark.home_seq < current.home_seq || back && !copied || mark.home_seq > last {
                return Err(StoreError::Stream("watermark regressed or exceeds applied rows".into()));
            }
            if mark.home_seq > current.home_seq + 1 {
                return Err(StoreError::Stream("watermark would skip an unapplied prefix".into()));
            }
            if held.is_none() && !write.core.watermarks.read().unwrap_or_else(PoisonError::into_inner).contains_key(home) {
                // A home newly held here: every follower looks at it.
                write.draft.told.rescan = true;
            }
            write.draft.state.hold_log(home);
            let heard = |step: &Drafted| matches!(step, Drafted::Heard { log, .. } if log == home);
            match write.draft.steps.last_mut().filter(|step| heard(step)) {
                Some(step) => *step = Drafted::Heard { log: home.to_owned(), at: mark.applied_through },
                None if back || mark.applied_through > current.applied_through || current == Watermark::ZERO => {
                    write.draft.steps.push(Drafted::Heard { log: home.to_owned(), at: mark.applied_through });
                }
                None => {}
            }
            write.draft.told.marks.insert(home.to_owned(), mark);
            Ok(())
        })
    }

    /// Begins a full copy of `home`: what is held of it stays until [`Write::finish_snapshot`].
    pub fn reset_replica(&mut self, home: &str) -> Result<(), StoreError> {
        if home == self.core.home {
            return Err(StoreError::OwnHome { home: home.to_owned() });
        }
        self.draft.copying = Some(Copying {
            home: home.to_owned(),
            kinds: BTreeMap::new(),
            documents: BTreeMap::new(),
            carried: BTreeMap::new(),
            causes: Vec::new(),
        });
        Ok(())
    }

    /// Drops everything this store holds of `home`, as if it had never followed it: for a home that
    /// is gone. Following it again begins with a full copy.
    pub fn forget(&mut self, home: &str) -> Result<(), StoreError> {
        self.guarded(|write| {
            if home == write.core.home {
                return Err(StoreError::OwnHome { home: home.to_owned() });
            }
            let kinds: Vec<KindCode> = write.core.kinds.iter().map(|set| set.code).collect();
            write.draft.state.forget_log(home)?;
            write.draft.steps.push(Drafted::Forgotten(home.to_owned()));
            let told = &mut write.draft.told;
            told.marks.remove(home);
            told.moved.remove(home);
            told.copied.remove(home);
            told.unknown.remove(home);
            told.forgotten.insert(home.to_owned());
            told.kinds.extend(kinds);
            told.rescan = true;
            Ok(())
        })
    }

    /// The full copy of `home` under way.
    fn copying(&mut self, home: &str) -> Result<&mut Copying, StoreError> {
        let copying = self.draft.copying.as_mut().filter(|copying| copying.home == home);
        copying.ok_or_else(|| StoreError::Stream(format!("no full copy of {home} is under way")))
    }

    /// Adds one resource to the full copy of its home under way: its rows by name, as its home sent
    /// them, so what this build does not declare is kept.
    pub fn restore(&mut self, snapshot: &Snapshot) -> Result<(), StoreError> {
        self.sequence(&snapshot.home, snapshot.version)?;
        if let Some((hash, _)) = snapshot.rows.objects.iter().find(|(hash, bytes)| Hash::of(bytes) != **hash) {
            return Err(StoreError::TamperedObject { hash: *hash });
        }
        let identity = Identity { kind: snapshot.kind, name: snapshot.name.clone(), home: snapshot.home.clone() };
        let mismatch = |change: &ChangeHeader| Malformed::ChangeMismatch { home: change.home.clone(), seq: change.seq };
        // A record's changes are its home's: a cause from elsewhere, or later than the snapshot's
        // version, is not this record's.
        if let Some(cause) = snapshot.cause.as_ref().filter(|cause| cause.home != snapshot.home || cause.seq > snapshot.version) {
            return Err(mismatch(cause).into());
        }
        // The snapshot's version is its newest entry's sequence: `entries` are earlier ones, while a
        // receipt may be that one.
        let entries = snapshot.entries.iter().map(|entry| (entry, snapshot.version.saturating_sub(1)));
        let receipts = snapshot.receipts.iter().map(|entry| (entry, snapshot.version));
        let mut carried: BTreeMap<u64, Entry> = BTreeMap::new();
        for (CarriedEntry { event, change }, newest) in entries.chain(receipts) {
            if event.identity() != identity || event.home_seq > newest || change.home != event.home || change.seq != event.change {
                return Err(Malformed::ChangeMismatch { home: event.home.clone(), seq: event.home_seq }.into());
            }
            carried.insert(change.seq, Entry::Change(change.clone()));
            carried.insert(event.home_seq, Entry::Event(event.clone()));
        }
        if let Some(cause) = &snapshot.cause {
            carried.insert(cause.seq, Entry::Change(cause.clone()));
        }
        let headers = match (snapshot.tables.is_empty(), self.view().sql(snapshot.kind)) {
            (true, Ok(sql)) => sql.headers(),
            _ => snapshot.tables.clone(),
        };
        let shape = || Malformed::Shape { table: snapshot.kind.to_string() };
        if headers.len() != snapshot.rows.tables.len() {
            return Err(shape().into());
        }
        let widths = headers.iter().zip(&snapshot.rows.tables);
        for (TableHeader { key, columns, .. }, rows) in widths {
            if rows.iter().any(|row| row.key.len() != key.len() || row.values.len() != columns.len()) {
                return Err(shape().into());
            }
        }
        let tables: Vec<SnapshotTable> =
            headers.into_iter().map(|TableHeader { path, key, columns }| SnapshotTable { path, key, columns }).collect();
        let record = SnapshotRecord {
            n: snapshot.name.clone(),
            s: snapshot.version,
            c: snapshot.created_at,
            m: snapshot.made_by.clone(),
            w: snapshot.cause.as_ref().map(Why::from),
            r: snapshot
                .rows
                .tables
                .iter()
                .map(|rows| rows.iter().map(|row| row.key.iter().chain(&row.values).cloned().collect()).collect())
                .collect(),
            u: snapshot.unread,
        };
        let copying = self.copying(&snapshot.home)?;
        if let Some((seq, entry)) = carried.iter().find(|(seq, entry)| copying.carried.get(seq).is_some_and(|held| held != *entry)) {
            return Err(Malformed::ChangeMismatch { home: entry.log().to_owned(), seq: *seq }.into());
        }
        let document = copying.kinds.entry(snapshot.kind).or_insert_with(|| SnapshotDocument::new(snapshot.kind.as_str(), tables.clone()));
        if document.records.is_empty() {
            document.tables = tables;
        } else if document.tables != tables {
            return Err(StoreError::Stream(format!("the copy names kind {}'s tables twice over", snapshot.kind)));
        }
        document.records.push(record);
        copying.carried.extend(carried);
        copying.documents.extend(snapshot.rows.objects.iter().map(|(hash, bytes)| (*hash, bytes.clone())));
        copying.causes.extend(snapshot.cause.as_ref().map(|cause| (snapshot.kind, snapshot.name.clone(), cause.seq)));
        Ok(())
    }

    /// Adds a deleted resource, whose delete is at `home_seq`, to the full copy under way.
    pub fn restore_identity(&mut self, identity: &Identity, home_seq: u64) -> Result<(), StoreError> {
        self.sequence(&identity.home, home_seq)?;
        let copying = self.copying(&identity.home)?;
        let document = copying.kinds.entry(identity.kind).or_insert_with(|| SnapshotDocument::new(identity.kind.as_str(), Vec::new()));
        document.deleted.push(SnapshotDeleted { n: identity.name.clone(), s: home_seq });
        Ok(())
    }

    /// Installs the full copy of `home` under way as its state through `home_seq`: it replaces
    /// everything held of the home.
    pub fn finish_snapshot(&mut self, home: &str, home_seq: u64) -> Result<(), StoreError> {
        self.copying(home)?;
        let Some(mut copying) = self.draft.copying.take() else { return Ok(()) };
        self.guarded(|write| {
            let mut parts = Vec::new();
            for (kind, document) in &mut copying.kinds {
                document.records.sort_by(|left, right| left.n.cmp(&right.n));
                document.deleted.sort();
                if let Some(pair) = document.records.windows(2).find(|pair| pair[0].n == pair[1].n) {
                    return Err(StoreError::Exists { kind: *kind, name: pair[0].n.clone() });
                }
                let body = document.encode().map_err(|error| StoreError::Stream(error.to_string()))?;
                parts.push(SnapshotPart { kind: kind.as_str().to_owned(), body });
            }
            write.draft.state.install(home, home_seq, &parts)?;
            write.draft.state.know_causes(home, copying.causes);
            for (hash, bytes) in &copying.documents {
                write.draft.documents.insert(*hash, Arc::from(bytes.as_slice()));
            }
            let mut named = BTreeSet::new();
            write.draft.state.named_documents(home, &mut named);
            write.view().documents(&named.into_iter().collect::<Vec<_>>())?;
            for entry in copying.carried.values() {
                match entry {
                    Entry::Change(change) => write.draft.state.note_change(Arc::new(change.clone())),
                    Entry::Event(_) => write.keep_documents(entry),
                }
            }
            // A part is written as this build reads it, so what is on disk is what is in memory.
            let saved_at = stream::watermark(&write.core.watermarks, home).applied_through;
            let copy = FullCopy {
                log: home.to_owned(),
                position: home_seq,
                saved_at,
                parts: write.draft.state.parts(home)?,
                documents: copying.documents,
                carried: copying.carried.into_values().collect(),
            };
            write.draft.steps.push(Drafted::Replaced(Box::new(copy)));
            let told = &mut write.draft.told;
            told.kinds.extend(copying.kinds.keys().copied());
            told.applied.extend(copying.kinds.keys().copied());
            told.moved.insert(home.to_owned());
            told.copied.insert(home.to_owned());
            told.unknown.remove(home);
            told.rescan = true;
            let heard = told.marks.get(home).map_or(saved_at, |mark| mark.applied_through);
            told.marks.insert(home.to_owned(), Watermark { home_seq, applied_through: heard });
            Ok(())
        })
    }

    /// Puts everything written on disk and makes it what readers read: when it returns, it is done.
    /// A write that wrote nothing waits only for those it was made on.
    pub fn commit(mut self) -> Result<(), StoreError> {
        let Some(permit) = self.permit.take() else { return Err(StoreError::Superseded) };
        let draft = std::mem::replace(&mut self.draft, Draft::on(self.core.published()));
        if draft.copying.is_some() {
            return Err(StoreError::Stream("the write ends within a full copy".into()));
        }
        if draft.steps.is_empty() && draft.told.marks.is_empty() {
            drop(permit);
            return match self.core.wait_for(self.base) {
                true => Ok(()),
                false => Err(StoreError::Superseded),
            };
        }
        let documents = draft.documents.into_iter().collect();
        self.core.commit(permit, self.base, draft.state, LogWrite { link: None, steps: steps(draft.steps) }, documents, draft.told)
    }
}

/// The steps the log takes: each run of one log's entries as one batch.
fn steps(drafted: Vec<Drafted>) -> Vec<LogStep> {
    let mut steps: Vec<LogStep> = Vec::new();
    for step in drafted {
        match (step, steps.last_mut()) {
            (Drafted::Entry(entry), Some(LogStep::Append(batch))) if batch.log == entry.log() => batch.entries.push(entry),
            (Drafted::Entry(entry), _) => {
                steps.push(LogStep::Append(Batch {
                    log: entry.log().to_owned(),
                    expected: entry.position(),
                    term: TERM,
                    entries: vec![entry],
                }));
            }
            (Drafted::Carried(entry), Some(LogStep::Carry { log, entries })) if log == entry.log() => entries.push(entry),
            (Drafted::Carried(entry), _) => steps.push(LogStep::Carry { log: entry.log().to_owned(), entries: vec![entry] }),
            (Drafted::Replaced(copy), _) => steps.push(LogStep::Replace(*copy)),
            (Drafted::Heard { log, at }, _) => steps.push(LogStep::Hear { log, at }),
            (Drafted::Forgotten(log), _) => steps.push(LogStep::Forget { log }),
        }
    }
    steps
}
