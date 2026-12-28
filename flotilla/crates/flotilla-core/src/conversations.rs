//! Agent sessions' conversations, as the events a Fearnought view reads: the runtime's, which
//! follows the crews it runs and holds the stores the others' logs are shipped to.

use async_trait::async_trait;
use conversation_events::{Event, Hello, Page};
use flotilla_address::Address;
use futures::stream::BoxStream;

#[async_trait]
pub trait Conversations: Send + Sync {
    /// Follows `session`'s conversation: after the event `after` where the stream can go on from
    /// it, else from a snapshot of the newest items.
    async fn watch(&self, session: &Address, after: Option<u64>) -> Result<Watched, Unserved>;
    /// At least `limit` of the items before the event `before`, or all of them where there are fewer.
    async fn page(&self, session: &Address, before: u64, limit: u32) -> Result<Page, Unserved>;
}

/// A followed conversation. Its events end when the session does; any other end is an error, and a
/// reader asks again from the last it had. Nothing is read but as they are taken.
pub struct Watched {
    pub hello: Hello,
    /// The home that may hold more of a conversation this host has only the saved start of.
    pub more_at: Option<String>,
    pub events: BoxStream<'static, Result<Event, String>>,
}

/// What is said of a session nothing here knows.
pub const UNKNOWN_SESSION: &str = "There is no such crew here. One that ended over a week ago is no longer listed.";

/// Why a conversation is not served, said for the person reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unserved {
    UnknownSession(String),
    NotStarted(String),
    /// No such crew's conversation is served yet.
    Unsupported(String),
    /// It could not be read now, and may be later.
    Unavailable(String),
    Unreadable(String),
    /// What it was asked for by is a place in the conversation as it was numbered before its end.
    Renumbered(String),
    /// It has ended, and nothing of it was kept.
    NotSaved(String),
    /// Its crew runs at this home, which can serve it.
    At(String),
}
