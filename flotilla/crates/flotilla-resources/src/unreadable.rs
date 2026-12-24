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
    let held = reads.unreadable(&crew_codes(reads))?;
    Ok(held.into_iter().find(|record| names_crew_of(&record.name, launch_of(convoy))))
}

/// The kinds of a crew's records: its vessels, sessions and feeders.
pub fn crew_codes(reads: &dyn LifecycleReads) -> Vec<KindCode> {
    record_codes(reads, &[RecordSet::Vessels, RecordSet::Terminals, RecordSet::Feeders])
}

/// Whether `record`, a crew record's name, may be of a launch of `launch_of`: it is named after it.
pub fn names_crew_of(record: &str, launch_of: &str) -> bool {
    record.contains(launch_of) || record.contains(&checkout_path_component(launch_of))
}

/// The unreadable session and feeder launches that may run in environment `environment` (in any,
/// where none is named), at any home.
pub fn sessions_in(reads: &dyn LifecycleReads, environment: Option<&str>) -> Result<Vec<UnreadableRecord>, String> {
    let mut held = reads.unreadable(&record_codes(reads, &[RecordSet::Terminals, RecordSet::Feeders]))?;
    held.retain(|record| environment.is_none_or(|environment| record.may_hold("environment", environment)));
    Ok(held)
}

/// The unreadable record of `kinds`, at any home, that `refusal` names: a reader refused for it
/// waits for its next entry, which alone can change the answer, and not for time.
pub fn refused_by(reads: &dyn LifecycleReads, kinds: &[KindCode], refusal: &str) -> Option<Identity> {
    named_in(reads.unreadable(kinds).ok()?, refusal)
}

/// The one of `unreadable` that `refusal` names, with its reason.
pub fn named_in(unreadable: Vec<UnreadableRecord>, refusal: &str) -> Option<Identity> {
    let named = unreadable.into_iter().find(|record| refusal.contains(&record.name) && refusal.contains(&record.reason));
    named.map(|record| Identity { kind: record.code, name: record.name, home: record.home })
}

/// Why record `name` was not found: the one of `unreadable` of that name, which is held here and
/// does not read, else that it is `missing`.
pub fn not_found(unreadable: &[UnreadableRecord], name: &str, missing: impl Into<String>) -> String {
    unreadable.iter().find(|record| record.name == name).map_or_else(|| missing.into(), ToString::to_string)
}

/// Refuses, naming the first of `unreadable`, where it holds any: a decision on what is absent
/// waits for them.
pub fn none(unreadable: impl IntoIterator<Item = UnreadableRecord>) -> Result<(), String> {
    unreadable.into_iter().next().map_or(Ok(()), |record| Err(record.to_string()))
}
