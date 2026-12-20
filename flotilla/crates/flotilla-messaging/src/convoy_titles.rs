//! Convoy titles resolved to addresses, nearest first (#4959). A title is what people call a
//! convoy; a message always names the address the title resolved to, never the title.

use std::fmt::Write;

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_resources::convoy::engine::convoy_reference_address;
use serde::{Deserialize, Serialize};

use crate::{Convoy, ReadResourceObject, ReceiverCatalog, ResourceError};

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

impl TitleLevel {
    fn describe(self) -> &'static str {
        match self {
            Self::StartedByYou => "started by you",
            Self::OwnConvoy => "your own convoy",
            Self::Project => "in your project",
            Self::Fleet => "in the fleet",
        }
    }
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

impl TitledContacts {
    pub fn render(&self) -> String {
        let mut text = format!("\n## Title `{}`\n\n", self.title);
        match self.level {
            None => text.push_str("No convoy has this title.\n"),
            Some(level) => {
                if self.candidates.len() > 1 {
                    writeln!(text, "{} convoys {} have this title; name one by its address:", self.candidates.len(), level.describe())
                        .expect("String write");
                } else {
                    writeln!(text, "One convoy {} has this title:", level.describe()).expect("String write");
                }
                for candidate in &self.candidates {
                    writeln!(text, "- `{}` (convoy `{}`, project `{}`)", candidate.address, candidate.name, candidate.project)
                        .expect("String write");
                }
            }
        }
        text
    }
}

/// Every convoy held in `namespace`, to resolve a title over.
pub async fn listed_convoys(catalog: &ReceiverCatalog, namespace: &str) -> Result<Vec<ReadResourceObject<Convoy>>, ResourceError> {
    catalog.convoys.listed(namespace).await
}

/// The convoys among `convoys` titled `title` (ignoring case and surrounding space), at the
/// level nearest `caller` that holds one: what the caller started, its own convoy, its project,
/// then the fleet. A convoy that has no title is called by its name, so it matches its name.
pub fn resolve_title<'a>(
    convoys: impl IntoIterator<Item = &'a ReadResourceObject<Convoy>>,
    caller: &TitleCaller<'_>,
    title: &str,
) -> TitledContacts {
    let wanted = title.trim().to_lowercase();
    let mut nearest: Option<TitleLevel> = None;
    let mut candidates = Vec::new();
    for convoy in convoys {
        let convoy = &convoy.object;
        let name = convoy.metadata.name.as_str();
        let called = convoy.spec.title_or(name);
        if called.trim().to_lowercase() != wanted {
            continue;
        }
        // A convoy with no address cannot be messaged, so it is no candidate.
        let Ok(address) = convoy_reference_address(name, &convoy.spec.project_ref).map(|address| address.to_string()) else { continue };
        let level = level_of(convoy, caller);
        if nearest.is_some_and(|nearest| level > nearest) {
            continue;
        }
        if nearest != Some(level) {
            nearest = Some(level);
            candidates.clear();
        }
        candidates.push(TitledConvoy {
            address,
            name: name.to_owned(),
            title: called.to_owned(),
            project: convoy.spec.project_ref.clone(),
        });
    }
    candidates.sort_by(|a, b| a.address.cmp(&b.address));
    TitledContacts { title: title.trim().to_owned(), level: nearest, candidates }
}

fn level_of(convoy: &flotilla_resources::ResourceObject<Convoy>, caller: &TitleCaller<'_>) -> TitleLevel {
    if convoy.spec.started_by.as_ref().is_some_and(|starter| started_by(&starter.session, caller)) {
        TitleLevel::StartedByYou
    } else if convoy.metadata.name == caller.convoy {
        TitleLevel::OwnConvoy
    } else if convoy.spec.project_ref == caller.project {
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
