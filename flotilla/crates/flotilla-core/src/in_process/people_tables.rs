//! The `fleet_people` and `fleet_devices` tables: who is in the fleet and the devices they use, as
//! this home's copy of its Muster roster has them (#5370). Rows are read from that copy as they are
//! asked for. A fleet whose charter still lists its people has none. Also how messages name them.

use std::sync::Arc;

use flotilla_address::{Address, Kind};
use flotilla_muster::People;
use flotilla_protocol::table::Row;
use flotilla_schema::{ColumnType, Described, TableSet};
use serde_json::json;
use tokio::sync::watch;

use super::memory_tables::{layout, Column, MemoryTable};

const PEOPLE: &str = "fleet_people";
const DEVICES: &str = "fleet_devices";
const ID: &str = "id";
const KEY: &str = "key";
const ADDRESS: &str = "address";
const PERSON: &str = "person";
const NAME: &str = "name";
const LABEL: &str = "label";

const PERSON_COLUMNS: &[Column] = &[
    (NAME, ColumnType::Text, true, "Name"),
    (ADDRESS, ColumnType::Text, true, "Address"),
    ("name_shared", ColumnType::Bool, true, "Name shared"),
    ("devices", ColumnType::Integer, true, "Devices"),
];

const DEVICE_COLUMNS: &[Column] = &[
    (PERSON, ColumnType::Text, true, "Person's id"),
    (NAME, ColumnType::Text, true, "Person"),
    (LABEL, ColumnType::Text, true, "Device"),
    ("instance", ColumnType::Text, false, "Tender instance"),
];

/// The people in the fleet.
pub(super) struct PeopleTable(pub(super) Arc<People>);

/// The devices each of them has.
pub(super) struct DevicesTable(pub(super) Arc<People>);

/// How messages name the fleet's people.
pub(super) struct Names(pub(super) Arc<People>);

impl flotilla_engine_messages::ports::PersonNames for Names {
    fn typed(&self, name: &str) -> Result<String, String> {
        self.0.typed(name)
    }
    fn recorded(&self, name: &str) -> String {
        self.0.recorded(name)
    }
    fn shown(&self, name: &str) -> String {
        self.0.shown(name)
    }
}

impl MemoryTable for PeopleTable {
    fn description(&self) -> TableSet {
        let mut set = layout(PEOPLE, ID, PERSON_COLUMNS, &[ADDRESS], &[]).finish();
        set.kind = "FleetPerson".into();
        set.tables[0].described.extend([
            Described::Titled {
                title: "Fleet people",
                holds: "Who is in this fleet, by the id records say them by and the name they go by.",
            },
            Described::Role { column: NAME, role: "caption" },
        ]);
        set
    }

    fn rows(&self) -> Result<(Vec<Row>, u64), String> {
        let counted = *self.0.changes().borrow();
        self.0.read(|_| ())?;
        let row = |person: flotilla_muster::FleetPerson| {
            let id = person.id.to_string();
            Row::from([
                (ID.into(), json!(id)),
                (NAME.into(), json!(person.name)),
                (ADDRESS.into(), json!(Address::root(Kind::Person, &id).ok().as_ref().map(Address::as_str))),
                ("name_shared".into(), json!(person.name_shared)),
                ("devices".into(), json!(person.devices.len())),
            ])
        };
        Ok((self.0.people().into_iter().map(row).collect(), counted))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.0.changes()
    }
}

impl MemoryTable for DevicesTable {
    fn description(&self) -> TableSet {
        let mut set = layout(DEVICES, KEY, DEVICE_COLUMNS, &[], &[]).finish();
        set.kind = "FleetDevice".into();
        set.tables[0].described.extend([
            Described::Titled {
                title: "Devices",
                holds: "The devices of this fleet's people, each with the Tender instance it connects as.",
            },
            Described::Parent { column: PERSON, table: PEOPLE, key: ID },
            Described::Role { column: LABEL, role: "caption" },
        ]);
        set
    }

    fn rows(&self) -> Result<(Vec<Row>, u64), String> {
        let counted = *self.0.changes().borrow();
        self.0.read(|_| ())?;
        let mut rows = Vec::new();
        for person in self.0.people() {
            for device in person.devices.values() {
                rows.push(Row::from([
                    (KEY.into(), json!(device.key)),
                    (PERSON.into(), json!(person.id)),
                    (NAME.into(), json!(person.name)),
                    (LABEL.into(), json!(device.label)),
                    ("instance".into(), json!(device.seen_as.first().map(|key| key.fingerprint().to_string()))),
                ]));
            }
        }
        Ok((rows, counted))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.0.changes()
    }
}
