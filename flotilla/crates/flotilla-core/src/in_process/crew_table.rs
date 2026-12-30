//! The `crew` table: each crew member of the open convoys at every home, by the inbox its messages
//! go to, and the verb that sends it one while it can take one. Its rows are read from the engine's
//! records as they are asked for, and nothing is kept.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_address::{Address, Kind};
use flotilla_protocol::table::Row;
use flotilla_resources::{
    convoy::engine::seat_address, convoy_compose::phases_known, convoy_records::ConvoyRecord, lifecycle_reads::LifecycleReads,
    CrewWorkPhase,
};
use flotilla_schema::{ColumnType, Described, Layout, TableSet};
use serde_json::json;
use tokio::sync::watch;

use super::{crew_changes_count::CrewChangesCount, memory_tables::MemoryTable};

const ADDRESS: &str = "address";
const CONVOY: &str = "convoy";
const ROLE: &str = "role";
const PHASE: &str = "phase";
const MESSAGE_VERB: &str = "message_verb";

/// The verb that sends a crew member a message.
const SEND: &str = "message.send";

/// The columns beside the key, each with its title and whether every row has it.
const COLUMNS: &[(&str, bool, &str)] =
    &[(CONVOY, true, "Convoy"), (ROLE, true, "Role"), (PHASE, true, "Phase"), (MESSAGE_VERB, false, "Message verb")];

/// The crews `reads` hold, as a table.
pub(super) struct CrewTable {
    reads: Arc<dyn LifecycleReads>,
    changes: Arc<CrewChangesCount>,
}

impl CrewTable {
    pub(super) fn new(reads: Arc<dyn LifecycleReads>, changes: Arc<CrewChangesCount>) -> Self {
        Self { reads, changes }
    }
}

impl MemoryTable for CrewTable {
    fn description(&self) -> TableSet {
        let mut layout = Layout::description("crew");
        layout.key(|layout| {
            layout.column(ADDRESS, ColumnType::Text, true);
            layout.address();
            layout.property("title", json!("Inbox"));
        });
        for (name, required, title) in COLUMNS {
            layout.column(name, ColumnType::Text, *required);
            layout.property("title", json!(title));
            if *name == CONVOY {
                layout.address();
            }
        }
        let mut set = layout.finish();
        set.kind = "Crew".into();
        set.tables[0].described.extend([
            Described::Titled { title: "Crew", holds: "Each role at work in an open convoy, with the inbox to reach it at." },
            Described::Link { table: "agent_session", fields: &[("address", "inbox")] },
            Described::Role { column: ROLE, role: "caption" },
            Described::Role { column: PHASE, role: "state" },
            Described::Role { column: MESSAGE_VERB, role: "message" },
            Described::About { column: CONVOY, kind: Kind::Convoy.token(), fills: const { &[(ROLE, ADDRESS, Kind::Role.token())] } },
        ]);
        set
    }

    /// One row of each inbox: of this home's convoy, else another's.
    fn rows(&self) -> Result<(Vec<Row>, u64), String> {
        // Counted before the read, so a change during it is counted after these rows.
        let counted = self.changes.now();
        let convoys = self.reads.convoys()?;
        let mut records = convoys.every()?.records;
        records.retain(|record| record.ended.is_none() && !record.retired);
        records.sort_by_key(|record| record.home == convoys.home());
        let mut rows = BTreeMap::new();
        for record in &records {
            for row in crew(self.reads.as_ref(), record)? {
                rows.insert(row[ADDRESS].to_string(), row);
            }
        }
        Ok((rows.into_values().collect(), counted))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

/// A row for each role in `convoy`'s crews; none once it is over, or while its crew's records
/// cannot be read.
fn crew(reads: &dyn LifecycleReads, convoy: &ConvoyRecord) -> Result<Vec<Row>, String> {
    let Some(reading) = phases_known(reads, convoy)? else { return Ok(Vec::new()) };
    if reading.phase.is_terminal() {
        return Ok(Vec::new());
    }
    let project = Address::project(&convoy.project).map_err(|error| error.to_string())?;
    let mut roles = BTreeMap::<&str, Vec<CrewWorkPhase>>::new();
    for (role, phase) in reading.crew.values().flatten() {
        roles.entry(role).or_default().push(*phase);
    }
    roles
        .into_iter()
        .map(|(role, phases)| {
            let address = seat_address(&project, &convoy.name, role)?;
            let taking: Vec<_> = phases.iter().filter(|phase| phase.takes_messages()).collect();
            let phase = taking.first().copied().unwrap_or(&phases[0]);
            // A role two vessels have names no one of them to send to.
            let verb = (taking.len() == 1).then_some(SEND);
            Ok(Row::from([
                (ADDRESS.into(), json!(address.as_str())),
                (CONVOY.into(), json!(address.parent().as_ref().map(Address::as_str))),
                (ROLE.into(), json!(role)),
                (PHASE.into(), json!(format!("{phase:?}"))),
                (MESSAGE_VERB.into(), json!(verb)),
            ]))
        })
        .collect()
}
