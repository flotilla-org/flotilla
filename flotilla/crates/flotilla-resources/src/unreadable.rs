//! A record held here that this build cannot decode, as its readers and a person see it.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use flotilla_schema::{Identity, KindCode};

use crate::{
    checkout_path::checkout_path_component,
    convoy::launch_of,
    lifecycle_reads::{record_codes, LifecycleReads, RecordSet},
    Convoy, ResourceObject, CONVOY_UNREADABLE_ANNOTATION,
};

/// A stored record this build cannot decode. It is held: a reader that decides on what is absent
/// counts it as there, and one that needs what it says is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableRecord {
    /// Its kind, as its stored kind is named.
    pub kind: String,
    pub code: KindCode,
    pub name: String,
    pub home: String,
    /// The column whose value does not decode, and that value, where one is why.
    pub column: Option<String>,
    pub value: Option<String>,
    /// Why it does not decode.
    pub reason: String,
    pub created_at: Option<DateTime<Utc>>,
    /// Its stored text columns that do read, by name; a reference as the name it holds.
    pub texts: BTreeMap<String, String>,
    /// Each set of texts it holds, by field.
    pub sets: BTreeMap<String, BTreeSet<String>>,
}

impl UnreadableRecord {
    /// Whether its text `column` may hold `value`: unless it reads as another.
    pub fn may_hold(&self, column: &str, value: &str) -> bool {
        self.texts.get(column).is_none_or(|held| held == value)
    }

    /// Whether its set `field`, which selects everything while empty, may select `value`.
    pub fn may_select(&self, field: &str, value: &str) -> bool {
        self.sets.get(field).is_none_or(|held| held.is_empty() || held.contains(value))
    }
}

impl std::fmt::Display for UnreadableRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} `{}` of home {} is held here but this build cannot read it: {}", self.kind, self.name, self.home, self.reason)
    }
}

/// Why the convoy views could not read `convoy`'s launch. They list such a launch with no status
/// and the reason; a launch they read always has a status, and never carries the reason.
pub fn unreadable_reason(convoy: &ResourceObject<Convoy>) -> Option<&String> {
    convoy.metadata.annotations.get(CONVOY_UNREADABLE_ANNOTATION).filter(|_| convoy.status.is_none())
}

/// Refuses, naming the first of `convoys` whose launch could not be read, where there is any.
pub fn no_convoy<'a>(convoys: impl IntoIterator<Item = &'a ResourceObject<Convoy>>) -> Result<(), String> {
    let unread = convoys.into_iter().find_map(|convoy| Some((&convoy.metadata.name, unreadable_reason(convoy)?)));
    unread.map_or(Ok(()), |(name, reason)| Err(format!("convoy {name} is held here but this build cannot read it: {reason}")))
}

/// An unreadable vessel, session or feeder launch that may be of convoy `convoy`'s crew, at any
/// home: what the crew is doing is then not known. Each is named after the convoy it is of.
pub fn crew_of(reads: &dyn LifecycleReads, convoy: &str) -> Result<Option<UnreadableRecord>, String> {
    let held = reads.unreadable(&record_codes(reads, &[RecordSet::Vessels, RecordSet::Terminals, RecordSet::Feeders]))?;
    let of = launch_of(convoy);
    let slug = checkout_path_component(of);
    Ok(held.into_iter().find(|record| record.name.contains(of) || record.name.contains(&slug)))
}

/// The unreadable session launches that may run in environment `environment` (in any, where none
/// is named), at any home.
pub fn sessions_in(reads: &dyn LifecycleReads, environment: Option<&str>) -> Result<Vec<UnreadableRecord>, String> {
    let mut held = reads.unreadable(&reads.terminals()?.codes())?;
    held.retain(|record| environment.is_none_or(|environment| record.may_hold("environment", environment)));
    Ok(held)
}

/// The unreadable record of `kinds`, at any home, that `refusal` names: a reader refused for it
/// waits for its next entry, which alone can change the answer, and not for time.
pub fn refused_by(reads: &dyn LifecycleReads, kinds: &[KindCode], refusal: &str) -> Option<Identity> {
    let held = reads.unreadable(kinds).ok()?;
    let named = held.into_iter().find(|record| refusal.contains(&record.name) && refusal.contains(&record.reason));
    named.map(|record| Identity { kind: record.code, name: record.name, home: record.home })
}

/// Refuses, naming the first of `unreadable`, where it holds any: a decision on what is absent
/// waits for them.
pub fn none(unreadable: impl IntoIterator<Item = UnreadableRecord>) -> Result<(), String> {
    unreadable.into_iter().next().map_or(Ok(()), |record| Err(record.to_string()))
}
