//! What tables ask of the connection they are read over, and what it brings
//! back. A host moves both: it takes each [`Ask`] off a [`Reads`], serves it
//! in its slot, and gives back what comes.

use std::collections::VecDeque;
use std::time::Duration;

use binnacle_described::{Event, HostRequest};
use tender_types::api::ErrorBody;

/// What an ask is served in. One in a slot replaces the one before it there:
/// nothing the earlier one brings may be given back once it is taken.
pub type Slot = u64;

/// One ask of a connection.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Opens a watch, whose events come until the slot is asked again.
    Watch(HostRequest),
    /// Sends a verb's run, or reads how it goes: one event comes.
    Invoke(HostRequest),
    /// Reads a path after a wait, again until it is served.
    Read(String, Duration),
    /// Follows a path of Tender's control API, line by line.
    Follow(String),
    /// Stops what the slot serves.
    Close,
}

/// What came for a slot.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum Came {
    Event(Event),
    /// A read's body, once it was served.
    Read(Vec<u8>),
    /// The server refused a read, and why; it is asked again.
    Refused(Refused),
    /// A line of a followed feed.
    Line(Vec<u8>),
    /// A followed feed couldn't be read, or ended, and why; it is read
    /// again from its start.
    Lost(String),
}

/// An answer that wasn't 2xx.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub status: u16,
    pub why: String,
}

impl Refused {
    pub fn new(status: u16, body: &[u8]) -> Refused {
        Refused { status, why: refusal(Some(status), body) }
    }
}

/// Something read over a connection its host holds.
pub trait Reads {
    /// The next ask to serve, in order, or `None`.
    fn poll_ask(&mut self) -> Option<(Slot, Ask)>;
    /// Keeps what came for `slot` until the reader next takes it in.
    fn receive(&mut self, slot: Slot, came: Came);
}

/// The asks a reader has made and its host hasn't yet taken, and what came
/// that the reader hasn't.
#[derive(Default)]
pub(crate) struct Port {
    asks: VecDeque<(Slot, Ask)>,
    came: VecDeque<(Slot, Came)>,
}

impl Port {
    pub(crate) fn watch(&mut self, slot: Slot, request: HostRequest) {
        self.ask(slot, Ask::Watch(request));
    }

    pub(crate) fn invoke(&mut self, slot: Slot, request: HostRequest) {
        self.ask(slot, Ask::Invoke(request));
    }

    pub(crate) fn read(&mut self, slot: Slot, path: &str) {
        self.read_after(slot, path, Duration::ZERO);
    }

    pub(crate) fn read_after(&mut self, slot: Slot, path: &str, wait: Duration) {
        self.ask(slot, Ask::Read(path.to_owned(), wait));
    }

    pub(crate) fn follow(&mut self, slot: Slot, path: &str) {
        self.ask(slot, Ask::Follow(path.to_owned()));
    }

    pub(crate) fn close(&mut self, slot: Slot) {
        self.ask(slot, Ask::Close);
    }

    fn ask(&mut self, slot: Slot, ask: Ask) {
        self.asks.push_back((slot, ask));
    }

    pub(crate) fn poll_ask(&mut self) -> Option<(Slot, Ask)> {
        self.asks.pop_front()
    }

    pub(crate) fn receive(&mut self, slot: Slot, came: Came) {
        self.came.push_back((slot, came));
    }

    pub(crate) fn has_come(&self) -> bool {
        !self.came.is_empty()
    }

    pub(crate) fn take(&mut self) -> Option<(Slot, Came)> {
        self.came.pop_front()
    }
}

/// Why a request was refused: the error body's message, else its status.
pub fn refusal(status: Option<u16>, body: &[u8]) -> String {
    let message = serde_json::from_slice::<ErrorBody>(body).ok().map(|e| e.message).filter(|m| !m.is_empty());
    match (status, message) {
        (Some(status), Some(message)) => format!("HTTP {status}: {message}"),
        (Some(status), None) => format!("HTTP {status}"),
        (None, Some(message)) => message,
        (None, None) => String::from_utf8_lossy(body).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_says_the_servers_message_or_its_status() {
        assert_eq!(refusal(Some(403), br#"{"code":"denied","message":"not for host callers"}"#), "HTTP 403: not for host callers");
        assert_eq!(refusal(Some(404), b"no"), "HTTP 404");
        assert_eq!(refusal(None, b"no named pipes here"), "no named pipes here");
    }
}
