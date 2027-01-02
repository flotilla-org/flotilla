//! Reads of what no listing holds any more: one subject's row by its
//! address, since a retired record's still says how it ended, and who worked
//! in a convoy that has retired.

use binnacle_described::{decode_json_line, decoded, encoded, Message, Row, Schema, Wire};

use crate::port::{Came, Port, Slot};
use crate::runs::Ticket;
use crate::subjects::{finished, Crew};

/// The first slot a read is served in, past any run's.
const FIRST: Slot = 1 << 33;
/// The table of sessions' terminals, which keeps those that ended.
pub(crate) const LAUNCHES: &str = "terminal_session";

/// What a read of a subject's state found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateRead {
    pub ticket: Ticket,
    /// Whether the table answered: a read it refused, or that found no table
    /// to ask, says nothing of the subject.
    pub answered: bool,
    /// None where the table has no row of the subject, or says no state.
    pub state: Option<String>,
    /// What the row says of that state, such as why it failed.
    pub message: Option<String>,
    /// The row's caption.
    pub title: Option<String>,
    /// The convoy the row is of, if it is a convoy's.
    pub convoy: Option<Convoy>,
}

/// A convoy as its sessions name it: by its record, and the home that holds
/// that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Convoy {
    pub home: String,
    pub name: String,
}

impl Convoy {
    /// The convoy that the session at `address` is of.
    pub fn of_session(address: &str) -> Option<Convoy> {
        let mut segments = address.split('/');
        let home = segments.next()?.strip_prefix("host:").and_then(decoded)?;
        let name = segments.next()?.strip_prefix("convoy:").and_then(decoded)?;
        Some(Convoy { home, name })
    }

    /// The address of its session `name` in `role`.
    fn session(&self, role: &str, name: &str) -> String {
        format!("host:{}/convoy:{}/role:{}/session:{}", encoded(&self.home), encoded(&self.name), encoded(role), encoded(name))
    }
}

/// Who worked in a convoy that is over: nobody where the table doesn't say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewRead {
    pub ticket: Ticket,
    pub crew: Crew,
}

enum What {
    State,
    Crew(Convoy),
}

#[derive(Default)]
pub(crate) struct States {
    reading: Vec<(Slot, Ticket, What)>,
    read: Vec<StateRead>,
    crews: Vec<CrewRead>,
    started: u64,
}

impl States {
    /// Whether `slot` is one of a read's, or past them.
    pub(crate) fn holds(slot: Slot) -> bool {
        slot >= FIRST
    }

    /// Reads the row of the subject at `address` in the table `source`, its
    /// name and the field that holds its subjects' addresses.
    pub(crate) fn start(&mut self, ticket: Ticket, source: Option<(&str, &str)>, address: &str, port: &mut Port) {
        match source {
            Some((table, field)) => self.ask(ticket, What::State, table, &within(field, address), port),
            None => self.read.push(unanswered(ticket)),
        }
    }

    /// Reads who worked in `convoy`, where the table that says is `served`.
    pub(crate) fn start_crew(&mut self, ticket: Ticket, convoy: &Convoy, served: bool, port: &mut Port) {
        match served {
            true => {
                let query = format!("columns=agent_session,role&{}", within("convoy", &convoy.name));
                self.ask(ticket, What::Crew(convoy.clone()), LAUNCHES, &query, port);
            }
            false => self.crews.push(CrewRead { ticket, crew: finished(Vec::new()) }),
        }
    }

    fn ask(&mut self, ticket: Ticket, what: What, table: &str, query: &str, port: &mut Port) {
        let slot = FIRST + self.started;
        self.started += 1;
        port.read(slot, &format!("/tables/{}/rows?format=jsonl&namespace=flotilla&{query}", encoded(table)));
        self.reading.push((slot, ticket, what));
    }

    /// Takes what came for the read in `slot`.
    pub(crate) fn came(&mut self, slot: Slot, came: Came, port: &mut Port) {
        let (schema, rows) = match came {
            Came::Read(body) => table(&body),
            // Asked again, it would be refused again.
            Came::Refused(_) => {
                port.close(slot);
                (None, Vec::new())
            }
            _ => return,
        };
        let Some(at) = self.reading.iter().position(|(reading, ..)| *reading == slot) else { return };
        let (_, ticket, what) = self.reading.remove(at);
        match what {
            What::State => {
                let said = |role: &str| {
                    let row = rows.first()?;
                    schema.as_ref()?.role_fields(role).find_map(|field| text(row, &field.name)).map(str::to_owned)
                };
                let convoy = rows.first().and_then(|row| {
                    let (home, name) = (text(row, "home")?, text(row, "metadata.name")?);
                    Some(Convoy { home: home.to_owned(), name: name.to_owned() })
                });
                let message = rows.first().and_then(|row| text(row, "status.message")).map(str::to_owned);
                self.read.push(StateRead {
                    ticket,
                    answered: schema.is_some(),
                    state: said("state"),
                    message,
                    title: said("caption"),
                    convoy,
                });
            }
            What::Crew(convoy) => {
                let session = |row: &Row| Some(convoy.session(text(row, "role")?, text(row, "agent_session")?));
                self.crews.push(CrewRead { ticket, crew: finished(rows.iter().filter_map(session).collect()) });
            }
        }
    }

    /// Ends each read of a state still out, unanswered.
    pub(crate) fn end(&mut self) {
        let of_state = self.reading.extract_if(.., |(.., what)| matches!(what, What::State));
        self.read.extend(of_state.map(|(_, ticket, _)| unanswered(ticket)));
    }

    pub(crate) fn take(&mut self) -> Vec<StateRead> {
        std::mem::take(&mut self.read)
    }

    pub(crate) fn take_crews(&mut self) -> Vec<CrewRead> {
        std::mem::take(&mut self.crews)
    }
}

fn unanswered(ticket: Ticket) -> StateRead {
    StateRead { ticket, answered: false, state: None, message: None, title: None, convoy: None }
}

/// The clause that keeps the rows whose `field` is `is`.
fn within(field: &str, is: &str) -> String {
    format!("where={}", encoded(&format!("{field} == {}", serde_json::json!(is))))
}

fn text<'a>(row: &'a Row, field: &str) -> Option<&'a str> {
    row.get(field).and_then(Wire::as_str)
}

/// A table's answer, as far as it reads.
fn table(body: &[u8]) -> (Option<Schema>, Vec<Row>) {
    let (mut schema, mut all) = (None, Vec::new());
    for line in body.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()) {
        match decode_json_line(line) {
            Ok(Message::Table(table)) => schema = Some(table.schema),
            Ok(Message::Rows(rows)) => all.extend(rows.rows),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    (schema, all)
}
