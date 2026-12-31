//! Plain kinds on the engine store (#3824 layer 0): resources with no machine.
//!
//! A plain kind is a spec and nothing else: no state, no edges, no records. Its home creates it,
//! edits it whole and deletes it, each one write in its own transaction, logged as a `create`,
//! `edit` or `delete` entry, so its replicas follow it over the change stream like every engine
//! kind. Nothing but the home writes its records; other homes' rows are read as they arrived.
//!
//! Every write names a [`PendingChange`], the reason it was made (#4024). The change is opened at
//! the first write that logs anything and shared by every later write of it, so one apply of many
//! records is one change, and an apply that changes nothing records no change.

use std::sync::{Arc, Mutex};

use flotilla_schema::{ChangeHeader, CreatedAt, Kind, KindRegistry, NewChange, RegistryError};
use flotilla_schema_sqlite::{ChangeId, Loaded, StoreError, StoreHandle, Write};

use crate::lock_store;

/// A plain resource as stored: its identity, its version (the home sequence of its last write)
/// and its spec.
#[derive(Debug, Clone, PartialEq)]
pub struct Plain<K> {
    pub name: String,
    pub home: String,
    pub version: u64,
    pub spec: K,
}

/// A plain write the store refused.
#[derive(Debug)]
pub enum PlainError {
    /// A create of a name live at this home.
    Exists {
        kind: &'static str,
        name: String,
    },
    /// No live resource of this kind and name at this home. A resource homed elsewhere is
    /// `Missing` here too: only its home writes it.
    Missing {
        kind: &'static str,
        name: String,
    },
    /// The resource moved past the version the writer read.
    Conflict {
        kind: &'static str,
        name: String,
        expected: u64,
        stored: u64,
    },
    Store(StoreError),
}

impl std::fmt::Display for PlainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Exists { kind, name } => write!(f, "{kind} `{name}` already exists here"),
            Self::Missing { kind, name } => write!(f, "{kind} `{name}` is not stored here"),
            Self::Conflict { kind, name, expected, stored } => {
                write!(f, "{kind} `{name}` is at version {stored}, not {expected}")
            }
            Self::Store(error) => write!(f, "{error}"),
        }
    }
}
impl std::error::Error for PlainError {}
impl From<StoreError> for PlainError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// A change a writer is making (#4024): who, when and from what, opened at its first write that
/// logs anything and named by every later one. Share one across an apply's writes so they are one
/// change.
#[derive(Debug)]
pub struct PendingChange {
    change: NewChange,
    joins: bool,
    opened: Mutex<Option<ChangeId>>,
}

impl PendingChange {
    pub fn new(change: NewChange) -> Self {
        Self { change, joins: false, opened: Mutex::new(None) }
    }

    /// A change that joins this home's newest change naming its first item, when that change has
    /// the same writer, items and asker: one reason, such as a root's pass at one revision, is one change
    /// however many writes carry it. A change with no items never joins. Only the newest change
    /// naming the item is joined, so another writer's change naming it in between starts a new one;
    /// a joined change keeps its first write's time, which is when the reason was first written.
    pub fn joining(change: NewChange) -> Self {
        Self { change, joins: true, opened: Mutex::new(None) }
    }

    /// What the change records: its writer, time and items.
    pub fn change(&self) -> &NewChange {
        &self.change
    }

    /// When a resource this change creates was created, for its create entry to carry: the change's
    /// `created` when set, and a joining change's own time, since a joined change keeps an earlier
    /// write's time. None for a change of its own, whose time is the creation time.
    pub fn created(&self) -> Option<CreatedAt> {
        self.change.created.or_else(|| self.joins.then(|| CreatedAt::from(self.change.at)))
    }

    /// The change, once a write has opened it.
    pub fn opened(&self) -> Option<ChangeId> {
        *self.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The change's id in `write`'s transaction, opening it there if no write has: `true` with it
    /// when this call opened it, so a write that then fails can forget it ([`PendingChange::forget`]).
    pub fn id(&self, write: &mut Write<'_>) -> Result<(ChangeId, bool), StoreError> {
        let mut opened = self.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(id) = *opened {
            return Ok((id, false));
        }
        if let Some(first) = self.change.items.first().filter(|_| self.joins) {
            let joined = write.latest_own_change_naming(&first.record)?.filter(|existing| {
                existing.writer == self.change.writer && existing.items == self.change.items && existing.by == self.change.by
            });
            if let Some(existing) = joined {
                // Joined, not opened: a failed write leaves the existing change as it was.
                let id = ChangeId(existing.seq);
                *opened = Some(id);
                return Ok((id, false));
            }
        }
        let id = write.open_change(&self.change)?;
        *opened = Some(id);
        Ok((id, true))
    }

    /// Forgets a change whose opening write was not committed.
    pub fn forget(&self, id: ChangeId) {
        let mut opened = self.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *opened == Some(id) {
            *opened = None;
        }
    }
}

/// Runs `body` in one write naming `change`'s id, and commits; a change this write opened is
/// forgotten again if the write does not commit.
fn in_change<T>(
    store: &Arc<StoreHandle>,
    change: &PendingChange,
    body: impl FnOnce(&mut Write<'_>, ChangeId) -> Result<T, PlainError>,
) -> Result<T, PlainError> {
    let mut store = lock_store(store);
    let mut write = store.write()?;
    let (id, opened) = change.id(&mut write)?;
    let done = body(&mut write, id).and_then(|value| write.commit().map(|()| value).map_err(PlainError::from));
    if done.is_err() && opened {
        change.forget(id);
    }
    done
}

/// Registers plain kind `K`: a stateless `#[derive(Stored)]` kind declaring no edges. It has no
/// machine, so it has no diagram.
pub fn register_plain<K: Kind + Send + Sync + 'static>(kinds: &mut KindRegistry) -> Result<(), RegistryError> {
    kinds.register::<K>()
}

/// One home's writer and reader of plain kinds over a shared [`StoreHandle`], beside the machine kinds'
/// `StoreLog` on the same store.
#[derive(Clone)]
pub struct PlainLog {
    store: Arc<StoreHandle>,
    home: String,
}

impl PlainLog {
    pub fn new(store: Arc<StoreHandle>) -> Self {
        let home = lock_store(&store).home().to_owned();
        Self { store, home }
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    /// Creates `name` at this home as part of `change`; refused as `Exists` if it is live here.
    pub fn create<K: Kind>(&self, name: &str, spec: &K, change: &PendingChange) -> Result<u64, PlainError> {
        if self.get::<K>(name, &self.home)?.is_some() {
            return Err(PlainError::Exists { kind: K::KIND, name: name.to_owned() });
        }
        in_change(&self.store, change, |write, id| {
            let inserted = match change.created() {
                Some(created) => write.insert_created(name, spec, id, created),
                None => write.insert(name, spec, id),
            };
            let stamp = inserted.map_err(|error| match error {
                StoreError::Exists { .. } => PlainError::Exists { kind: K::KIND, name: name.to_owned() },
                error => PlainError::Store(error),
            })?;
            Ok(stamp.version)
        })
    }

    /// Replaces the spec of `name` homed here, read at `version`, as part of `change`. Only the
    /// changed fields and rows are written; an edit that changes nothing logs nothing, keeps the
    /// version and opens no change.
    pub fn edit<K: Kind + PartialEq>(&self, name: &str, version: u64, spec: &K, change: &PendingChange) -> Result<u64, PlainError> {
        {
            let mut store = lock_store(&self.store);
            let mut write = store.write()?;
            if self.read_at::<K>(&mut write, name, version)?.value == *spec {
                return Ok(version);
            }
        }
        in_change(&self.store, change, |write, id| {
            let current = self.read_at::<K>(write, name, version)?;
            Ok(write.update(&current, spec, id)?.version)
        })
    }

    /// Declares `name` homed here, read at `version`, again as part of `change`, changing none of
    /// its fields: its version moves and `change` is its last (#4024).
    pub fn touch<K: Kind>(&self, name: &str, version: u64, change: &PendingChange) -> Result<u64, PlainError> {
        in_change(&self.store, change, |write, id| {
            let current = self.read_at::<K>(write, name, version)?;
            Ok(write.touch::<K>(current.stamp(), id)?.version)
        })
    }

    /// The change that last wrote `name` homed at `home`: why it is as it is. None for a name never
    /// written.
    pub fn last_change<K: Kind>(&self, name: &str, home: &str) -> Result<Option<ChangeHeader>, PlainError> {
        let mut store = self.store.reader()?;
        let mut read = store.read()?;
        let Some(id) = read.resolve(K::CODE, name, home)? else { return Ok(None) };
        Ok(read.last_change(id)?)
    }

    /// Deletes `name` homed here, read at `version`, as part of `change`. Its history and identity
    /// stay (ADR 0064, #3392 G9).
    pub fn delete<K: Kind>(&self, name: &str, version: u64, change: &PendingChange) -> Result<(), PlainError> {
        in_change(&self.store, change, |write, id| {
            let current = self.read_at::<K>(write, name, version)?;
            write.delete::<K>(current.stamp(), id)?;
            Ok(())
        })
    }

    /// The live resource `name` homed at `home`, this one or another.
    pub fn get<K: Kind>(&self, name: &str, home: &str) -> Result<Option<Plain<K>>, PlainError> {
        let mut store = self.store.reader()?;
        let mut read = store.read()?;
        let Some(id) = read.resolve(K::CODE, name, home)? else { return Ok(None) };
        Ok(read.load::<K>(id)?.map(plain))
    }

    /// When `name` of `K` homed at `home` was last created.
    pub fn created<K: Kind>(&self, name: &str, home: &str) -> Result<CreatedAt, PlainError> {
        let mut store = self.store.reader()?;
        let mut read = store.read()?;
        let id = read.resolve(K::CODE, name, home)?.ok_or_else(|| missing::<K>(name))?;
        Ok(read.creation_time(id)?)
    }

    /// Every live resource of `K` homed at `home`, in id order, and the names of those this build
    /// cannot decode.
    pub fn list<K: Kind>(&self, home: &str) -> Result<Listed<K>, PlainError> {
        let mut store = self.store.reader()?;
        let mut read = store.read()?;
        let mut listed = Listed { read: Vec::new(), unreadable: Vec::new() };
        let mut after = None;
        loop {
            let page = read.scan::<K>(home, after, 64)?;
            for id in page.ids {
                match read.load::<K>(id) {
                    Ok(loaded) => listed.read.extend(loaded.map(plain)),
                    Err(error @ StoreError::Unreadable { .. }) => listed.unreadable.push(error),
                    Err(error) => return Err(error.into()),
                }
            }
            after = page.next;
            if after.is_none() {
                return Ok(listed);
            }
        }
    }
}

/// What [`PlainLog::list`] read.
#[derive(Debug)]
pub struct Listed<K> {
    pub read: Vec<Plain<K>>,
    /// The refusal of each held that this build cannot decode, naming it.
    pub unreadable: Vec<StoreError>,
}

impl<K> Listed<K> {
    /// Every resource listed, refused while one of them is unreadable.
    pub fn whole(self) -> Result<Vec<Plain<K>>, PlainError> {
        match self.unreadable.into_iter().next() {
            Some(error) => Err(error.into()),
            None => Ok(self.read),
        }
    }
}

impl PlainLog {
    /// `name` homed here, refused unless it is live at `version`.
    fn read_at<K: Kind>(&self, write: &mut Write<'_>, name: &str, version: u64) -> Result<Loaded<K>, PlainError> {
        let id = write.resolve(K::CODE, name, &self.home)?.ok_or_else(|| missing::<K>(name))?;
        let current = write.load::<K>(id)?.ok_or_else(|| missing::<K>(name))?;
        if current.version != version {
            return Err(PlainError::Conflict { kind: K::KIND, name: name.to_owned(), expected: version, stored: current.version });
        }
        Ok(current)
    }
}

fn missing<K: Kind>(name: &str) -> PlainError {
    PlainError::Missing { kind: K::KIND, name: name.to_owned() }
}

fn plain<K>(loaded: Loaded<K>) -> Plain<K> {
    Plain { name: loaded.name, home: loaded.home, version: loaded.version, spec: loaded.value }
}
