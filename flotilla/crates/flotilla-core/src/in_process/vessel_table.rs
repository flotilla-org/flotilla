//! The `vessels` table: each work's newest vessel launch as [`vessel_reads`] reads it, at every
//! home. Its rows are read from the engine's records as they are asked for, and nothing is kept.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_protocol::table::Row;
use flotilla_resources::{
    lifecycle_reads::LifecycleReads,
    vessel_reads::{self, VesselRead},
    VesselPhase,
};
use flotilla_schema::{ColumnType, Describe, Described, TableSet};
use flotilla_store::{ConvoyIdentity, CONVOYS, VESSELS};
use serde_json::json;
use tokio::sync::watch;

use super::{
    crew_changes_count::CrewChangesCount,
    memory_tables::{layout, Column, MemoryTable},
};

const NAME: &str = "metadata.name";
const CONVOY: &str = "convoy";
const ADDRESS: &str = "address";
const CONVOY_NAME: &str = "spec.convoy_ref";
const WORK: &str = "spec.vessel_name";
const HOST: &str = "host";
const PHASE: &str = "status.phase";
const CREATED: &str = "metadata.creationTimestamp";

const COLUMNS: &[Column] = &[
    (ADDRESS, ColumnType::Text, false, "Address"),
    (CONVOY, ColumnType::Text, false, "Parent"),
    (CONVOY_NAME, ColumnType::Text, true, "Convoy record"),
    ("convoy_name", ColumnType::Text, false, "Convoy"),
    (WORK, ColumnType::Text, true, "Vessel"),
    (PHASE, ColumnType::Text, true, "Phase"),
    ("message", ColumnType::Text, false, "Message"),
    ("home", ColumnType::Text, true, "Home"),
    (HOST, ColumnType::Text, true, "Host record"),
    ("host_name", ColumnType::Text, false, "Host"),
    ("environment", ColumnType::Text, false, "Environment"),
    ("suspended", ColumnType::Bool, true, "Suspended"),
    (CREATED, ColumnType::Timestamp, true, "Created"),
];

/// The vessels `reads` hold, as a table.
pub(super) struct VesselTable {
    reads: Arc<dyn LifecycleReads>,
    changes: Arc<CrewChangesCount>,
}

impl VesselTable {
    pub(super) fn new(reads: Arc<dyn LifecycleReads>, changes: Arc<CrewChangesCount>) -> Self {
        Self { reads, changes }
    }
}

impl MemoryTable for VesselTable {
    fn description(&self) -> TableSet {
        let mut layout = layout(VESSELS, NAME, COLUMNS, &[ADDRESS, CONVOY], &[(PHASE, <VesselPhase as Describe>::describe)]);
        layout.subject(flotilla_address::Kind::Vessel, ADDRESS);
        let mut set = layout.finish();
        set.kind = "Vessel".into();
        set.tables[0].described.extend([
            Described::Titled {
                title: "Vessels",
                holds: "Where each part of a convoy is worked on: the host, the environment and how it is going.",
            },
            Described::Link { table: "vessel", fields: &[("home", "resource.home"), ("metadata.name", "resource.name")] },
            Described::Link { table: "host", fields: &[("host", "resource.name")] },
            Described::Link { table: "environment", fields: &[("environment", "resource.name")] },
            Described::Role { column: PHASE, role: "state" },
            Described::Role { column: "home", role: "identity" },
            Described::Role { column: CONVOY_NAME, role: "identity" },
            Described::Role { column: HOST, role: "identity" },
            Described::Role { column: WORK, role: "caption" },
            Described::Parent { column: CONVOY_NAME, table: CONVOYS, key: NAME },
        ]);
        set
    }

    /// One row of each name: this home's launch, else another's.
    fn rows(&self) -> Result<(Vec<Row>, u64), String> {
        // Counted before the read, so a change during it is counted after these rows.
        let counted = self.changes.now();
        let mut rows = BTreeMap::new();
        for vessel in vessel_reads::listed(self.reads.as_ref(), [])? {
            let here = vessel.here;
            let name = vessel.name().to_owned();
            if here || !rows.contains_key(&name) {
                rows.insert(name, row(&vessel));
            }
        }
        Ok((rows.into_values().collect(), counted))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

/// What the placement that chose the vessel's host calls it.
fn host_name(vessel: &VesselRead) -> Option<&str> {
    let admission = vessel.convoy.as_ref()?.admission.as_ref();
    let pins = admission.into_iter().flat_map(|admission| admission.vessel_placements.values().map(|pin| &pin.decision));
    let hosts = pins.chain(vessel.convoy.as_ref()?.placement()).map(|decision| &decision.target_host);
    hosts.filter(|host| host.reference.as_str() == vessel.launch.host).map(|host| host.display_name.as_str()).next()
}

fn row(vessel: &VesselRead) -> Row {
    let convoy = vessel.convoy.as_ref().and_then(|convoy| {
        let role = convoy.role();
        ConvoyIdentity { record: &convoy.name, role: Some(role), project: Some(&convoy.project), terminal: vessel.convoy_over }.address()
    });
    let address = convoy.as_ref().and_then(|convoy| convoy.child(flotilla_address::Kind::Vessel, vessel.work()).ok());
    Row::from([
        (NAME.into(), json!(vessel.name())),
        (ADDRESS.into(), json!(address.as_ref().map(flotilla_address::Address::as_str))),
        (CONVOY.into(), json!(convoy.as_ref().map(flotilla_address::Address::as_str))),
        (CONVOY_NAME.into(), json!(vessel.launch.convoy)),
        ("convoy_name".into(), json!(vessel.convoy.as_ref().map(|convoy| convoy.role()))),
        (WORK.into(), json!(vessel.work())),
        (PHASE.into(), json!(format!("{:?}", vessel.phase))),
        ("message".into(), json!(vessel.message)),
        ("home".into(), json!(vessel.launch.home)),
        (HOST.into(), json!(vessel.launch.host)),
        ("host_name".into(), json!(host_name(vessel))),
        ("environment".into(), json!(vessel.environment_name())),
        ("suspended".into(), json!(vessel.is_suspended())),
        (CREATED.into(), json!(vessel.launch.requested_at)),
    ])
}
