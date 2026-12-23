//! The `vessels` table: each work's newest vessel launch as [`vessel_reads`] reads it, at every
//! home. Its rows are read from the engine's records as they are asked for, and nothing is kept.

use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

use flotilla_protocol::table::Row;
use flotilla_resources::{
    crew_changes,
    lifecycle_reads::LifecycleReads,
    vessel_reads::{self, VesselRead},
    Convoy, Resource,
};
use flotilla_schema::{
    reads::{attributed, caller},
    ColumnType, Described, Layout, TableSet,
};
use flotilla_store::{ConvoyIdentity, VESSELS};
use futures::StreamExt;
use serde_json::json;
use tokio::{sync::watch, task::AbortHandle};

use super::memory_tables::MemoryTable;

const NAME: &str = "metadata.name";
const CONVOY: &str = "convoy";
const ADDRESS: &str = "address";
const CONVOY_NAME: &str = "spec.convoy_ref";
const WORK: &str = "spec.vessel_name";
const PHASE: &str = "status.phase";
const CREATED: &str = "metadata.creationTimestamp";

/// The columns beside the key, each with its title and whether every row has it.
const COLUMNS: &[(&str, ColumnType, bool, &str)] = &[
    (ADDRESS, ColumnType::Text, false, "Address"),
    (CONVOY, ColumnType::Text, false, "Parent"),
    (CONVOY_NAME, ColumnType::Text, true, "Convoy"),
    (WORK, ColumnType::Text, true, "Vessel"),
    (PHASE, ColumnType::Text, true, "Phase"),
    ("message", ColumnType::Text, false, "Message"),
    ("home", ColumnType::Text, true, "Home"),
    ("host", ColumnType::Text, true, "Host"),
    ("environment", ColumnType::Text, false, "Environment"),
    ("suspended", ColumnType::Bool, true, "Suspended"),
    (CREATED, ColumnType::Timestamp, true, "Created"),
];

/// The vessels `reads` hold, as a table. It counts their changes once followed.
pub(super) struct VesselTable {
    reads: Arc<dyn LifecycleReads>,
    changes: Arc<watch::Sender<u64>>,
    following: OnceLock<AbortHandle>,
}

impl VesselTable {
    pub(super) fn new(reads: Arc<dyn LifecycleReads>) -> Self {
        Self { reads, changes: Arc::default(), following: OnceLock::new() }
    }

    /// Counts each change to what a vessel reads from now on, until this table is dropped.
    pub(super) fn follow(&self) {
        self.following.get_or_init(|| {
            let mut followed = crew_changes::changes(Arc::clone(&self.reads)).ready_chunks(256);
            let changes = Arc::clone(&self.changes);
            tokio::spawn(attributed(caller("vessels table"), async move {
                while followed.next().await.is_some() {
                    changes.send_modify(|changes| *changes += 1);
                }
            }))
            .abort_handle()
        });
    }
}

impl Drop for VesselTable {
    fn drop(&mut self) {
        if let Some(following) = self.following.get() {
            following.abort();
        }
    }
}

impl MemoryTable for VesselTable {
    fn description(&self) -> TableSet {
        let mut layout = Layout::description(VESSELS);
        layout.key(|layout| {
            layout.column(NAME, ColumnType::Text, true);
            layout.property("title", json!("Name"));
        });
        for (name, ty, required, title) in COLUMNS {
            layout.column(name, ty.clone(), *required);
            layout.property("title", json!(title));
            if matches!(*name, ADDRESS | CONVOY) {
                layout.address();
            }
        }
        layout.subject(flotilla_address::Kind::Vessel, ADDRESS);
        let mut set = layout.finish();
        set.kind = "Vessel".into();
        set.tables[0].described.extend([
            Described::Role { column: PHASE, role: "state" },
            Described::Role { column: WORK, role: "caption" },
            Described::Parent { column: CONVOY_NAME, table: Convoy::API_PATHS.plural, key: NAME },
        ]);
        set
    }

    /// One row of each name: this home's launch, else another's.
    fn rows(&self) -> Result<(Vec<Row>, u64), String> {
        // Counted before the read, so a change during it is counted after these rows.
        let counted = *self.changes.borrow();
        let mut rows = BTreeMap::new();
        for vessel in vessel_reads::listed(self.reads.as_ref())? {
            let here = vessel.here;
            let name = vessel.name().to_owned();
            if here || !rows.contains_key(&name) {
                rows.insert(name, row(&vessel)?);
            }
        }
        Ok((rows.into_values().collect(), counted))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

fn row(vessel: &VesselRead) -> Result<Row, String> {
    let convoy = vessel.convoy.as_ref().and_then(|convoy| {
        let role = convoy.role();
        ConvoyIdentity { record: &convoy.name, role: Some(role), project: Some(&convoy.project), terminal: vessel.convoy_over }.address()
    });
    let address = convoy.as_ref().and_then(|convoy| convoy.child(flotilla_address::Kind::Vessel, vessel.work()).ok());
    Ok(Row::from([
        (NAME.into(), json!(vessel.name())),
        (ADDRESS.into(), json!(address.as_ref().map(flotilla_address::Address::as_str))),
        (CONVOY.into(), json!(convoy.as_ref().map(flotilla_address::Address::as_str))),
        (CONVOY_NAME.into(), json!(vessel.launch.convoy)),
        (WORK.into(), json!(vessel.work())),
        (PHASE.into(), json!(format!("{:?}", vessel.phase))),
        ("message".into(), json!(vessel.message)),
        ("home".into(), json!(vessel.launch.home)),
        ("host".into(), json!(vessel.launch.host)),
        ("environment".into(), json!(vessel.environment_name())),
        ("suspended".into(), json!(vessel.is_suspended())),
        (CREATED.into(), json!(vessel.launch.requested_at)),
    ]))
}
