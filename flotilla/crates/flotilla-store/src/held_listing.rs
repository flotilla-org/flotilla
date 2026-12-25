//! What a held listing of engine records is built from (#3108): the index of the views
//! held.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_resources::engine_records::IndexCover;

/// The views a listing holds, by its own id for each, under each of their index keys as the
/// store's query index names them: a selecting query reads only the views it may select. A
/// port's [`flotilla_resources::engine_records::KindRecords::covered`] answers from one, with
/// each record's keys from [`crate::record_index_keys`].
pub struct ViewIndex<Id> {
    entries: BTreeMap<(String, String), BTreeSet<Id>>,
    keys: BTreeMap<Id, Vec<(String, String)>>,
}

impl<Id> Default for ViewIndex<Id> {
    fn default() -> Self {
        Self { entries: BTreeMap::new(), keys: BTreeMap::new() }
    }
}

impl<Id: Clone> Clone for ViewIndex<Id> {
    fn clone(&self) -> Self {
        Self { entries: self.entries.clone(), keys: self.keys.clone() }
    }
}

impl<Id: Ord + Clone> ViewIndex<Id> {
    /// Indexes view `id` under `keys` ([`crate::object_index_keys`]), in place of what it showed
    /// before.
    pub fn set(&mut self, id: &Id, keys: Vec<(String, String)>) {
        self.remove(id);
        for key in &keys {
            self.entries.entry(key.clone()).or_default().insert(id.clone());
        }
        self.keys.insert(id.clone(), keys);
    }

    pub fn remove(&mut self, id: &Id) {
        for key in self.keys.remove(id).into_iter().flatten() {
            if let Some(ids) = self.entries.get_mut(&key) {
                ids.remove(id);
                if ids.is_empty() {
                    self.entries.remove(&key);
                }
            }
        }
    }

    /// The views `cover` selects.
    pub fn covered(&self, cover: &IndexCover) -> BTreeSet<Id> {
        cover.select(&self.entries)
    }
}
