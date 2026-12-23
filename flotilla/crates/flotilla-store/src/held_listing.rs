//! What a held listing of engine records is built from (#3108): ticks for watchers and the index of
//! the views held.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_resources::engine_records::{IndexCover, Record};
use futures::{stream::BoxStream, StreamExt};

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

/// `object`, read at `home` and handed out at `version`, as the engine port's record.
pub(crate) fn view_record<R: flotilla_resources::Resource>(
    object: flotilla_resources::ResourceObject<R>,
    home: String,
    version: u64,
) -> Record<R> {
    Record {
        name: object.metadata.name,
        home,
        version,
        created_at: object.metadata.creation_timestamp,
        labels: object.metadata.labels,
        annotations: object.metadata.annotations,
        spec: object.spec,
        status: object.status,
    }
}

/// A tick per message on `changes`, and one when it lagged: a reader reads everything again.
pub(crate) fn ticks<T: Clone + Send + 'static>(changes: tokio::sync::broadcast::Receiver<T>) -> BoxStream<'static, ()> {
    futures::stream::unfold(changes, |mut changes| async move {
        match changes.recv().await {
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => Some(((), changes)),
            Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
        }
    })
    .boxed()
}
