//! The running cloud environments this daemon has not taken back since it started, as the
//! `unadopted_environment` table: `flotilla attach` says why such a vessel's sessions wait.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Mutex, PoisonError},
};

use flotilla_core::in_process::memory_tables::MemoryTable;
use flotilla_protocol::table::Row;
use flotilla_schema::{Describe, Described, RowWriter, TableSet};
use tokio::sync::watch;

const UNADOPTED_ENVIRONMENT: &str = "unadopted_environment";

/// An `unadopted_environment` row.
#[derive(Describe)]
struct UnadoptedEnvironment {
    #[shape(key)]
    environment: String,
    /// Why its last adoption failed, or that none has finished yet.
    reason: String,
}

/// The reasons by environment, from this daemon's memory.
#[derive(Default)]
pub(super) struct UnadoptedEnvironments {
    reasons: Mutex<BTreeMap<String, String>>,
    changes: watch::Sender<u64>,
}

impl UnadoptedEnvironments {
    /// Environment `name`'s adoption is under way: it waits for that unless an earlier one failed.
    pub(super) fn adopting(&self, name: &str) {
        self.change(|reasons| {
            reasons.entry(name.to_owned()).or_insert_with(|| "its adoption has yet to finish".to_owned());
        });
    }

    pub(super) fn failed(&self, name: &str, reason: String) {
        self.change(|reasons| {
            reasons.insert(name.to_owned(), reason);
        });
    }

    /// Environment `name` is taken back, or has nothing left to take back.
    pub(super) fn settled(&self, name: &str) {
        self.change(|reasons| {
            reasons.remove(name);
        });
    }

    /// Only the environments `live` still run at this home.
    pub(super) fn retain(&self, live: &BTreeSet<String>) {
        self.change(|reasons| reasons.retain(|name, _| live.contains(name)));
    }

    /// Counts a change only when the rows did: watchers wake on each count.
    fn change(&self, change: impl FnOnce(&mut BTreeMap<String, String>)) {
        let mut reasons = self.reasons.lock().unwrap_or_else(PoisonError::into_inner);
        let before = reasons.clone();
        change(&mut reasons);
        if *reasons != before {
            self.changes.send_modify(|changes| *changes += 1);
        }
    }
}

impl MemoryTable for UnadoptedEnvironments {
    fn description(&self) -> TableSet {
        let mut set = <UnadoptedEnvironment as Describe>::table_set();
        set.tables[0].described.extend([
            Described::Titled {
                title: "Environments not taken back",
                holds: "The environments still running here that this daemon has yet to take back since it started, and why.",
            },
            Described::Link { table: "environment", fields: &[("environment", "resource.name")] },
        ]);
        set
    }

    fn rows(&self) -> Result<(Vec<Row>, u64), String> {
        let reasons = self.reasons.lock().unwrap_or_else(PoisonError::into_inner);
        let rows = reasons
            .iter()
            .map(|(environment, reason)| UnadoptedEnvironment { environment: environment.clone(), reason: reason.clone() })
            .collect::<Vec<_>>();
        Ok((RowWriter::rows(UNADOPTED_ENVIRONMENT, &rows).remove(UNADOPTED_ENVIRONMENT).unwrap_or_default(), *self.changes.borrow()))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}
