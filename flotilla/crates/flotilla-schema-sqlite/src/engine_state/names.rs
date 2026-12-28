//! A map by record name whose keys are the names the state already holds.

use std::sync::Arc;

use flotilla_schema::KindCode;
use imbl::OrdMap;

use super::flat::Named;

type ByName<V> = OrdMap<Arc<str>, V>;

/// Values by record: by kind, home and name in turn, so a lookup borrows its key.
#[derive(Clone)]
pub(super) struct Names<V>(OrdMap<KindCode, OrdMap<Arc<str>, ByName<V>>>);

impl<V> Default for Names<V> {
    fn default() -> Names<V> {
        Names(OrdMap::new())
    }
}

impl<V: Clone> Names<V> {
    fn named(&self, record: Named<'_>) -> Option<&ByName<V>> {
        self.0.get(&record.kind)?.get(record.home)
    }

    pub(super) fn get(&self, record: Named<'_>) -> Option<&V> {
        self.named(record)?.get(record.name)
    }

    pub(super) fn get_mut(&mut self, record: Named<'_>) -> Option<&mut V> {
        self.0.get_mut(&record.kind)?.get_mut(record.home)?.get_mut(record.name)
    }

    /// `record`'s name as it is held here.
    pub(super) fn name(&self, record: Named<'_>) -> Option<&Arc<str>> {
        self.named(record)?.get_key_value(record.name).map(|(name, _)| name)
    }

    /// Holds `value` for the record called `name` of `kind` at `home`.
    pub(super) fn insert(&mut self, kind: KindCode, home: &str, name: Arc<str>, value: V) {
        let homes = self.0.entry(kind).or_default();
        if !homes.contains_key(home) {
            homes.insert(Arc::from(home), OrdMap::new());
        }
        homes.get_mut(home).expect("a home just held").insert(name, value);
    }

    pub(super) fn remove(&mut self, record: Named<'_>) {
        if self.get(record).is_none() {
            return;
        }
        let Some(homes) = self.0.get_mut(&record.kind) else { return };
        let Some(names) = homes.get_mut(record.home) else { return };
        names.remove(record.name);
        if names.is_empty() {
            homes.remove(record.home);
        }
    }
}
