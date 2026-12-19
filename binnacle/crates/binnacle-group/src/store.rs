//! An Item Source in memory: items by id, a version moved on by each
//! change, and a bounded journal of which items changed, from which it
//! gives the deltas since a version.

use std::collections::{HashSet, VecDeque};

use crate::engine::answer;
use crate::items::{Delta, Description, Item, ItemId, ItemSource, Query, Response, Version};

/// How many changes the journal of an [`ItemStore`] or a described source
/// keeps: deltas from further back are not given, and the client takes a
/// snapshot again.
pub const JOURNAL: usize = 4096;

/// Which items changed at which version, for giving deltas: a client at a
/// version from `floor` on gets the items changed since, each once, as it
/// is now (an upsert) or as gone (a remove).
#[derive(Clone, Debug, Default)]
pub struct Journal {
    version: u64,
    /// The oldest version deltas can be given from.
    floor: u64,
    changes: VecDeque<(u64, ItemId)>,
}

impl Journal {
    pub fn version(&self) -> Version {
        Version(self.version)
    }

    /// Item `id` changed (or came, or went): the version moves on.
    pub fn changed(&mut self, id: ItemId) {
        self.version += 1;
        self.changes.push_back((self.version, id));
        while self.changes.len() > JOURNAL {
            let (version, _) = self.changes.pop_front().expect("over the cap");
            self.floor = version;
        }
    }

    /// Everything may have changed: the version moves on, and no deltas
    /// reach past it.
    pub fn reset(&mut self) {
        self.version += 1;
        self.floor = self.version;
        self.changes.clear();
    }

    /// The items changed since `since`, each once in the order they last
    /// changed, or `None` if the journal no longer reaches back to it (or
    /// `since` is ahead of it).
    pub fn since(&self, since: Version) -> Option<Vec<ItemId>> {
        if since.0 < self.floor || since.0 > self.version {
            return None;
        }
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for &(_, id) in self.changes.iter().filter(|(v, _)| *v > since.0) {
            if seen.insert(id) {
                ids.push(id);
            }
        }
        Some(ids)
    }
}

/// An Item Source holding its items in memory, answering grouped queries
/// with the shared engine. Writers [`ItemStore::upsert`] and
/// [`ItemStore::remove`] items; readers take a snapshot and then the deltas
/// since.
#[derive(Clone, Debug, Default)]
pub struct ItemStore {
    description: Description,
    /// The items, in ascending id order.
    items: Vec<Item>,
    journal: Journal,
}

impl ItemStore {
    pub fn new(description: Description) -> Self {
        ItemStore {
            description,
            items: Vec::new(),
            journal: Journal::default(),
        }
    }

    /// The items, in ascending id order.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn get(&self, id: ItemId) -> Option<&Item> {
        let at = self.items.binary_search_by_key(&id, |i| i.id).ok()?;
        Some(&self.items[at])
    }

    /// `item` joins, or replaces the item with its id. One equal to the
    /// item it replaces changes nothing.
    pub fn upsert(&mut self, item: Item) {
        match self.items.binary_search_by_key(&item.id, |i| i.id) {
            Ok(at) if self.items[at] == item => return,
            Ok(at) => {
                self.journal.changed(item.id);
                self.items[at] = item;
            }
            Err(at) => {
                self.journal.changed(item.id);
                self.items.insert(at, item);
            }
        }
    }

    /// The item with id `id` goes. One the store does not hold is no
    /// matter.
    pub fn remove(&mut self, id: ItemId) {
        if let Ok(at) = self.items.binary_search_by_key(&id, |i| i.id) {
            self.items.remove(at);
            self.journal.changed(id);
        }
    }

    /// The description changes: every item is read again, so readers take a
    /// snapshot again.
    pub fn describe(&mut self, description: Description, items: Vec<Item>) {
        self.description = description;
        self.items = items;
        self.items.sort_by_key(|i| i.id);
        self.items.dedup_by_key(|i| i.id);
        self.journal.reset();
    }
}

impl ItemSource for ItemStore {
    fn description(&self) -> &Description {
        &self.description
    }

    fn version(&self) -> Version {
        self.journal.version()
    }

    fn snapshot(&self, out: &mut Vec<Item>) -> Version {
        out.clear();
        out.extend(self.items.iter().cloned());
        self.journal.version()
    }

    fn deltas(&self, since: Version, out: &mut Vec<Delta>) -> Option<Version> {
        out.clear();
        for id in self.journal.since(since)? {
            out.push(match self.get(id) {
                Some(item) => Delta::Upsert(item.clone()),
                None => Delta::Remove(id),
            });
        }
        Some(self.journal.version())
    }

    fn query(&self, query: &Query) -> Response {
        answer(&self.description, &self.items, query)
    }
}
