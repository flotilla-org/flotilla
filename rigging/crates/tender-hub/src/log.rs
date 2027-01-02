use serde::Serialize;
use tender_types::Fingerprint;

use crate::{Refused, Why};

/// A line for the hub's log. It never has a name, a network address, or
/// anything carried, and a key is cut short in it.
#[derive(Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Connected {
        key: Short,
        #[serde(rename = "as")]
        role: Role,
    },
    Joined {
        from: Short,
        to: Short,
    },
    /// The home `by` no longer accepts the key, which closed this many streams.
    TakenOut {
        key: Short,
        by: Short,
        closed: usize,
    },
    HomeAdded {
        key: Short,
        by: Short,
    },
    Refused {
        key: Short,
        why: Refused,
    },
    Closed {
        from: Short,
        to: Short,
        why: Why,
    },
}

#[derive(Serialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Home,
    Device,
    /// No home that is connected accepts it.
    Unknown,
}

/// The first 12 digits of a key's fingerprint.
#[derive(Serialize, Clone, Debug, Eq, PartialEq)]
pub struct Short(String);

impl From<&Fingerprint> for Short {
    fn from(key: &Fingerprint) -> Self {
        Self(key.0.chars().take(12).collect())
    }
}

impl Event {
    /// The line, of JSON, with the place it is about. A program whose log doesn't
    /// say when a line was written gives `at`.
    pub fn line(&self, place: &Fingerprint, at: Option<&str>) -> String {
        #[derive(Serialize)]
        struct Line<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            at: Option<&'a str>,
            place: Short,
            #[serde(flatten)]
            event: &'a Event,
        }
        serde_json::to_string(&Line { at, place: place.into(), event: self }).expect("names and numbers are JSON")
    }
}
