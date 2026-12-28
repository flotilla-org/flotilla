//! Reads of one subject's row by its address, for its state: a subject whose
//! record has retired is in no listing, and its row still says how it ended.

use binnacle_described::{decode_json_line, encoded, Message, Schema, Wire};

use crate::port::{Came, Port, Slot};
use crate::runs::Ticket;

/// The first slot a read is served in, past any run's.
const FIRST: Slot = 1 << 33;

/// What a read of a subject's state found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateRead {
    pub ticket: Ticket,
    /// None where the table has no row of the subject, or says no state.
    pub state: Option<String>,
}

#[derive(Default)]
pub(crate) struct States {
    reading: Vec<(Slot, Ticket)>,
    read: Vec<StateRead>,
    started: u64,
}

impl States {
    /// Whether `slot` is one of a read's.
    pub(crate) fn holds(slot: Slot) -> bool {
        slot >= FIRST
    }

    /// Reads the row of the subject at `address` in the table `source`, its
    /// name and the field that holds its subjects' addresses.
    pub(crate) fn start(&mut self, ticket: Ticket, source: Option<(&str, &str)>, address: &str, port: &mut Port) {
        let Some((table, field)) = source else {
            self.read.push(StateRead { ticket, state: None });
            return;
        };
        let slot = FIRST + self.started;
        self.started += 1;
        let clause = encoded(&format!("{field} == {}", serde_json::json!(address)));
        port.read(slot, &format!("/tables/{}/rows?format=jsonl&namespace=flotilla&where={clause}", encoded(table)));
        self.reading.push((slot, ticket));
    }

    /// Takes what came for the read in `slot`.
    pub(crate) fn came(&mut self, slot: Slot, came: Came, port: &mut Port) {
        let state = match came {
            Came::Read(body) => state(&body),
            // Asked again, it would be refused again.
            Came::Refused(_) => {
                port.close(slot);
                None
            }
            _ => return,
        };
        if let Some(at) = self.reading.iter().position(|(reading, _)| *reading == slot) {
            self.read.push(StateRead { ticket: self.reading.remove(at).1, state });
        }
    }

    pub(crate) fn take(&mut self) -> Vec<StateRead> {
        std::mem::take(&mut self.read)
    }
}

/// The state of the one row a table's answer has.
fn state(body: &[u8]) -> Option<String> {
    let mut schema: Option<Schema> = None;
    for line in body.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()) {
        match decode_json_line(line).ok()? {
            Message::Table(table) => schema = Some(table.schema),
            Message::Rows(rows) => {
                let row = rows.rows.first()?;
                return schema?.role_fields("state").find_map(|field| row.get(&field.name).and_then(Wire::as_str)).map(str::to_owned);
            }
            _ => {}
        }
    }
    None
}
