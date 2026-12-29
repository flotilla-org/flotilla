use std::{collections::BTreeMap, convert::Infallible};

use serde::{Deserialize, Serialize};

use crate::{ChangeId, FleetId, PersonId, Signed};

/// One device list or roster.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Record {
    DeviceList(PersonId),
    Roster(FleetId),
}

/// A change as a keeper holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub id: ChangeId,
    /// Which delivery brought it, counted up from 1. Changes with one number came together, so
    /// none of them came first. It decides what stays when only the order of arrival can.
    pub arrival: u64,
    pub change: Signed,
}

/// What a keeper asks of whatever program it runs in. [`contract::check`](crate::contract::check)
/// tests an implementation.
pub trait Store {
    type Error;

    /// Keeps `change` in `record`: whole or not at all, and for good once this returns. Adding a
    /// change whose id the record already holds leaves the first one as it was.
    fn add(&mut self, record: &Record, change: &Held) -> Result<(), Self::Error>;

    /// Every change in `record`, in any order; none if there is no such record.
    fn read(&self, record: &Record) -> Result<Vec<Held>, Self::Error>;

    /// Every record that holds a change, once each, in any order.
    fn records(&self) -> Result<Vec<Record>, Self::Error>;
}

/// A store that lasts as long as the value does.
#[derive(Clone, Debug, Default)]
pub struct MemoryStore(BTreeMap<Record, BTreeMap<ChangeId, Held>>);

impl Store for MemoryStore {
    type Error = Infallible;

    fn add(&mut self, record: &Record, change: &Held) -> Result<(), Infallible> {
        self.0.entry(record.clone()).or_default().entry(change.id.clone()).or_insert_with(|| change.clone());
        Ok(())
    }

    fn read(&self, record: &Record) -> Result<Vec<Held>, Infallible> {
        Ok(self.0.get(record).into_iter().flat_map(|changes| changes.values().cloned()).collect())
    }

    fn records(&self) -> Result<Vec<Record>, Infallible> {
        Ok(self.0.keys().cloned().collect())
    }
}
