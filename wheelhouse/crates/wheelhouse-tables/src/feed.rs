//! What feeds a described table's source over a connection: the watch of its
//! rows, its server's verbs and their runs, whoever draws the table.
use binnacle_core::Grid;
use binnacle_described::{DescribedSource, Event, HostRequest, Message, Scope, Status, Unserved, Verbs};

use crate::addressee::Addressee;
use crate::port::{Ask, Came, Port, Reads, Slot};

/// The slots: the rows' watch, each verbs table's, the
/// addressee's, then one per verb request from [`FIRST_RUN`] on.
const ROWS: Slot = 0;
pub(crate) const VERB_TABLES: [(Slot, &str); 2] = [(1, "verbs"), (2, "verbs_params")];
/// The watch of whom an inbox's messages go to.
const ADDRESSEE: Slot = 3;
const FIRST_RUN: Slot = 16;

/// How the watch stands, beyond what the source's status says.
#[derive(Clone, Debug, Default, PartialEq)]
enum Connection {
    #[default]
    Open,
    Retrying {
        attempt: u32,
        status: Option<u16>,
        body: String,
    },
    Failed {
        status: Option<u16>,
        body: String,
    },
}

/// What came for the rows, for their source.
#[allow(clippy::large_enum_variant)]
pub enum Fed {
    Message(Message),
    Ended,
}

pub struct Feed {
    /// Its server's verbs, built once from the `verbs` and `verbs_params`
    /// tables and shared with the source, whose row menus offer them.
    pub(crate) verbs: Verbs,
    /// Counts what came for `verbs`.
    pub(crate) catalogue: u64,
    learned: bool,
    /// Whom the messages in it go to, where it is another's inbox.
    pub(crate) addressee: Option<Addressee>,
    /// The slot the next verb request is sent in.
    next_run: Slot,
    port: Port,
    connection: Connection,
    /// Why a message of the rows couldn't be read, until they come afresh.
    unread: Option<String>,
}

impl Feed {
    pub(crate) fn new(verbs: Verbs, addressee: Option<Addressee>) -> Feed {
        Feed {
            verbs,
            catalogue: 0,
            learned: false,
            addressee,
            next_run: FIRST_RUN,
            port: Port::default(),
            connection: Connection::Open,
            unread: None,
        }
    }

    /// Feeds `source`, giving it the verbs in `namespace`.
    pub fn of(source: &mut DescribedSource, namespace: &str) -> Feed {
        let verbs = Verbs::new(Scope::new(namespace));
        source.set_verbs(verbs.clone());
        Feed::new(verbs, None)
    }

    /// The next thing that came for the rows, once what came before it for
    /// the verbs and their runs is taken in.
    pub fn next(&mut self, source: &mut DescribedSource, grid: &mut Grid) -> Option<Fed> {
        while let Some((slot, came)) = self.port.take() {
            let Came::Event(event) = came else { continue };
            if let Some(&(_, table)) = VERB_TABLES.iter().find(|(s, _)| *s == slot) {
                match event {
                    Event::Message(message) => {
                        self.verbs.receive(table, message);
                        self.learned = true;
                    }
                    Event::Ended => self.verbs.ended(table),
                    // A server without verbs: its rows' menus offer none.
                    _ => {}
                }
                continue;
            }
            if slot == ADDRESSEE {
                if let Some(addressee) = &mut self.addressee {
                    addressee.receive(event);
                }
                continue;
            }
            if slot != ROWS {
                if let Some(addressee) = &mut self.addressee {
                    addressee.answered(&event);
                }
                match event {
                    Event::Answered { invocation, status, body } => source.verb_answered(grid, &invocation, status, &body),
                    Event::Lost { invocation, .. } => source.verb_lost(grid, &invocation),
                    Event::Unserved(Unserved::Request(request)) => {
                        if let Some(invocation) = invocation_of(&request) {
                            source.verb_lost(grid, invocation);
                        }
                    }
                    _ => {}
                }
                continue;
            }
            match event {
                Event::Message(message) => {
                    self.connection = Connection::Open;
                    if matches!(message, Message::Table(_) | Message::Resync) {
                        self.unread = None;
                    }
                    return Some(Fed::Message(message));
                }
                Event::Ended => return Some(Fed::Ended),
                Event::Retrying { attempt, status, body, .. } => {
                    self.connection = Connection::Retrying { attempt, status, body: text(&body) };
                }
                // The transport does not open a failed watch again, so this
                // stands until the table is opened anew.
                Event::Failed { status, body } => self.connection = Connection::Failed { status, body: text(&body) },
                Event::Unserved(why) => self.connection = Connection::Failed { status: None, body: why.to_string() },
                // The stream goes on.
                Event::Undecodable(error) => self.unread = Some(error.to_string()),
                _ => {}
            }
        }
        None
    }

    /// Whether anything came for the verbs since this was last asked.
    pub fn learned(&mut self) -> bool {
        let learned = std::mem::take(&mut self.learned);
        self.catalogue += u64::from(learned);
        learned
    }

    /// Asks for what `source`, the addressee and the verbs ask.
    pub fn serve(&mut self, source: &mut DescribedSource) {
        while let Some(request) = source.poll_request() {
            match request {
                HostRequest::OpenWatch(_) => self.port.watch(ROWS, request),
                _ => {
                    self.port.invoke(self.next_run, request);
                    self.next_run += 1;
                }
            }
        }
        while let Some(request) = self.addressee.as_mut().and_then(Addressee::poll_request) {
            match request {
                HostRequest::OpenWatch(_) => self.port.watch(ADDRESSEE, request),
                _ => {
                    self.port.invoke(self.next_run, request);
                    self.next_run += 1;
                }
            }
        }
        while let Some(request) = self.verbs.poll_request() {
            let HostRequest::OpenWatch(watch) = &request else { continue };
            if let Some(&(slot, _)) = VERB_TABLES.iter().find(|(_, table)| *table == watch.table) {
                self.port.watch(slot, request);
            }
        }
    }

    /// Every slot it has asked in.
    pub fn slots(&self) -> impl Iterator<Item = Slot> {
        (ROWS..=ADDRESSEE).chain(FIRST_RUN..self.next_run)
    }

    /// What to say about the table above it, if anything: connecting,
    /// loading, retrying, failed, or only part of its rows shown.
    pub fn status(&self, source: &DescribedSource) -> Option<String> {
        status_line(&self.connection, source.status(), source.row_count())
    }

    /// Its rows may be older than the server's: their watch is lost or was
    /// refused.
    pub fn behind(&self) -> bool {
        self.connection != Connection::Open
    }

    /// Why a message of the rows couldn't be read, which they are without
    /// until they come afresh.
    pub fn unread(&self) -> Option<&str> {
        self.unread.as_deref()
    }
}

impl Reads for Feed {
    fn poll_ask(&mut self) -> Option<(Slot, Ask)> {
        self.port.poll_ask()
    }

    fn receive(&mut self, slot: Slot, came: Came) {
        self.port.receive(slot, came);
    }
}

/// The status line for a watch as it stands, its source's status, and the
/// rows it holds. Until the first rows or `synced` come, the table has no
/// rows yet, which the body must not take for an empty table.
fn status_line(connection: &Connection, status: &Status, rows: usize) -> Option<String> {
    match connection {
        Connection::Failed { status, body } => {
            return Some(match (status, body.is_empty()) {
                (None, _) => format!("Couldn't read the table: {body}"),
                (Some(status), true) => format!("Couldn't read the table: HTTP {status}"),
                (Some(status), false) => format!("Couldn't read the table: HTTP {status}: {body}"),
            });
        }
        Connection::Retrying { attempt, status, body } => {
            let why = match status {
                Some(status) => format!("HTTP {status}"),
                None => body.clone(),
            };
            return Some(format!("Reconnecting (attempt {attempt}): {why}"));
        }
        Connection::Open => {}
    }
    if !status.described {
        return Some("Connecting…".into());
    }
    if !status.synced && rows == 0 {
        return Some("Loading…".into());
    }
    if status.partial {
        return Some(format!("Showing the first {rows} rows"));
    }
    None
}

/// The run a verb request is for.
pub(crate) fn invocation_of(request: &HostRequest) -> Option<&str> {
    match request {
        HostRequest::InvokeVerb(verb) => Some(&verb.invocation),
        HostRequest::FollowCommand(command) => Some(&command.invocation),
        _ => None,
    }
}

/// The start of a server's answer, as one line of text.
fn text(body: &[u8]) -> String {
    const MOST: usize = 120;
    let text = String::from_utf8_lossy(body);
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MOST) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_described_table_is_loading_until_its_first_rows_or_synced() {
        let mut status = Status::default();
        status.described = true;
        assert_eq!(status_line(&Connection::Open, &status, 0).as_deref(), Some("Loading…"));
        assert_eq!(status_line(&Connection::Open, &status, 3), None, "rows have come");
        status.synced = true;
        assert_eq!(status_line(&Connection::Open, &status, 0), None, "synced with no rows: an empty table");
    }
}
