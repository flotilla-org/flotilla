//! What a started convoy's news to its starter is keyed by, shared by the crate that sends it and
//! the one that holds the convoy and its starter until it is sent (#5459).

use chrono::{DateTime, Utc};
use flotilla_address::{Address, Kind};

/// The home and name of the session at `address`, when it is one flotilla did not start
/// (`host:<home>/session:<name>`): none for a crew's, which is under its role.
pub fn outside_session(address: &Address) -> Option<(&str, &str)> {
    let session = address.kind() == Kind::Session && address.parent().is_some_and(|parent| parent.kind() == Kind::Host);
    address.get(Kind::Host).filter(|_| session).map(|home| (home, address.name()))
}

/// The producer key of a delivered turn: what it is from and the revision of what it is about.
pub fn turn_message_producer_key(source: &str, subject_revision: &str) -> String {
    format!("turn-delivery:{source}:{subject_revision}")
}

/// What the news that convoy launch `convoy` ended is sent as.
pub fn child_ended_source(convoy: &str) -> String {
    format!("child-ended:{convoy}")
}

/// The producer key of the news that convoy launch `convoy` ended at `at`.
pub fn child_ended_key(convoy: &str, at: DateTime<Utc>) -> String {
    turn_message_producer_key(&child_ended_source(convoy), &at.timestamp_micros().to_string())
}
