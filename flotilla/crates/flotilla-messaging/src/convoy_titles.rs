//! Convoy titles resolved to addresses, nearest first (#4959). A title is what people call a
//! convoy; a message always names the address the title resolved to, never the title.

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_resources::{
    convoy::engine::convoy_reference_address,
    convoy_records::{ListedConvoy, ListedRecord},
    lifecycle_reads::LifecycleReads,
};
use serde::{Deserialize, Serialize};

/// Who asks: the crew's convoy (its record name), its role there and its project.
#[derive(Debug, Clone, Copy)]
pub struct TitleCaller<'a> {
    pub convoy: &'a str,
    pub role: &'a str,
    pub project: &'a str,
}

/// How near the caller a level of candidates is, nearest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleLevel {
    /// Convoys the caller started.
    StartedByYou,
    /// The caller's own convoy.
    OwnConvoy,
    /// Convoys in the caller's project.
    Project,
    /// Convoys anywhere in the fleet.
    Fleet,
}

/// One convoy a title names: its address, what a message to it names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitledConvoy {
    pub address: String,
    pub name: String,
    pub title: String,
    pub project: String,
}

/// What a title resolved to: every convoy at the nearest level holding one with that title, and
/// that level; none anywhere is no level and no candidates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitledContacts {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<TitleLevel>,
    pub candidates: Vec<TitledConvoy>,
}

/// Every convoy listed, to resolve a title over.
pub fn listed_convoys(reads: &dyn LifecycleReads) -> Result<Vec<ListedConvoy>, String> {
    reads.convoys()?.unretired()
}

/// The convoys among `convoys` titled `title` (ignoring case and surrounding space), at the
/// level nearest `caller` that holds one: what the caller started, its own convoy, its project,
/// then the fleet. A convoy that has no title is called by its name, so it matches its name.
pub fn resolve_title<'a>(convoys: impl IntoIterator<Item = &'a ListedConvoy>, caller: &TitleCaller<'_>, title: &str) -> TitledContacts {
    let wanted = title.trim().to_lowercase();
    let mut nearest: Option<TitleLevel> = None;
    let mut candidates = Vec::new();
    for convoy in convoys {
        let Some(record) = &convoy.read else { continue };
        let name = convoy.name.as_str();
        let called = convoy.called();
        if called.trim().to_lowercase() != wanted {
            continue;
        }
        // A convoy with no address cannot be messaged, so it is no candidate.
        let Ok(address) = convoy_reference_address(name, &record.project).map(|address| address.to_string()) else { continue };
        let level = level_of(&convoy.name, record, caller);
        if nearest.is_some_and(|nearest| level > nearest) {
            continue;
        }
        if nearest != Some(level) {
            nearest = Some(level);
            candidates.clear();
        }
        candidates.push(TitledConvoy { address, name: name.to_owned(), title: called.to_owned(), project: record.project.clone() });
    }
    candidates.sort_by(|a, b| a.address.cmp(&b.address));
    TitledContacts { title: title.trim().to_owned(), level: nearest, candidates }
}

fn level_of(name: &str, convoy: &ListedRecord, caller: &TitleCaller<'_>) -> TitleLevel {
    if convoy.started_by.as_ref().is_some_and(|starter| started_by(starter, caller)) {
        TitleLevel::StartedByYou
    } else if name == caller.convoy {
        TitleLevel::OwnConvoy
    } else if convoy.project == caller.project {
        TitleLevel::Project
    } else {
        TitleLevel::Fleet
    }
}

/// Whether the starter's session address names a session of the caller's seat: its convoy and
/// role. A crew restarted in its seat still finds what its seat started.
fn started_by(session: &str, caller: &TitleCaller<'_>) -> bool {
    session
        .parse::<Address>()
        .is_ok_and(|address| address.get(AddressKind::Convoy) == Some(caller.convoy) && address.get(AddressKind::Role) == Some(caller.role))
}
