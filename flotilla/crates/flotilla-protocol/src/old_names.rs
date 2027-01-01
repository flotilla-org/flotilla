//! Which old names are still read, and who still needs each: the answer to
//! [`QueryOldNames`](crate::CommandAction::QueryOldNames). A name no side needs can be deleted.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};

#[derive(Debug, Clone, Default, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct OldNamesResponse {
    pub names: Vec<OldNameRow>,
    /// The clients heard from that no fleet update reaches. They hold no name open.
    pub outside: Vec<OldNameSide>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct OldNameRow {
    /// What it names: a `variant`, `field`, `verb`, `parameter` or `column`.
    pub kind: String,
    /// The type, verb or table it is a name in; empty for a verb.
    pub of: String,
    pub name: String,
    /// What it is called now; none where it was removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now: Option<String>,
    /// The version of each interface that brought the name it has now.
    pub since: BTreeMap<String, u32>,
    /// How often it was used at the homes that answered, since each one's daemon started.
    pub uses: u64,
    /// Who still needs it; where there is none, it can go now.
    pub needed_by: Vec<OldNameSide>,
}

impl OldNameRow {
    pub fn same_name(&self, other: &Self) -> bool {
        (&self.kind, &self.of, &self.name) == (&other.kind, &other.of, &other.name)
    }
}

/// A side of an interface: a host, a vessel or a client.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct OldNameSide {
    /// `host`, `vessel`, `client`, `vessels and clients` of a home that did not answer for its own, or
    /// `hosts` of the fleet while not all of them are known.
    pub side: String,
    pub name: String,
    /// The host a vessel or client calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The versions it speaks, where it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaks: Option<String>,
    /// When it last said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard_at: Option<DateTime<Utc>>,
    /// Why it counts as needing the name, where its versions do not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

impl OldNamesResponse {
    /// Adds what another home answered: a name both list has the uses and the sides of both.
    pub fn with(&mut self, other: Self) {
        for row in other.names {
            match self.names.iter_mut().find(|known| known.same_name(&row)) {
                None => self.names.push(row),
                Some(known) => {
                    known.uses += row.uses;
                    for side in row.needed_by {
                        // Every home names every host it holds the record of.
                        if !known.needed_by.iter().any(|held| (&held.side, &held.name, &held.host) == (&side.side, &side.name, &side.host))
                        {
                            known.needed_by.push(side);
                        }
                    }
                }
            }
        }
        self.outside.extend(other.outside);
    }
}
