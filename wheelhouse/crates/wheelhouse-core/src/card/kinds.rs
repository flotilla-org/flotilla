//! The Profiles of cards and what differs by kind, both data
//! (`profiles.json`). docs/design/cards.md, "Profiles".
use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value as Json;

use crate::profiles::{Ladder, Resolution, Setting};

/// The Profile names every kind has, from the least to the most.
pub const ROLES: [&str; 4] = ["Compact", "Standard", "Detailed", "Preview"];
/// The person's setting of a Profile for each kind (docs/design/settings.md).
pub const SETTING: &str = "card_profiles";

/// What can't be told from the types and roles of a kind's facts. Each list
/// holds tests of a fact ([`super::Fact`]), the first met winning.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Kind {
    /// What a person calls one.
    pub what: Option<String>,
    /// Used where its sidebar template gives none.
    pub icon: Option<String>,
    pub title: Vec<String>,
    pub needs_you: Vec<String>,
    pub failed: Option<Vec<String>>,
    pub working: Option<Vec<String>>,
    pub tool: Vec<String>,
    pub model: Vec<String>,
    pub doing: Vec<String>,
    pub since: Vec<String>,
    /// Rows to follow past a linked one, as `table>table`.
    pub through: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    /// By kind, `generic` for every one, then by scope.
    pub defs: Json,
    pub defaults: Json,
    #[serde(default)]
    kinds: BTreeMap<String, Kind>,
}

impl Catalog {
    pub fn builtin() -> &'static Catalog {
        static BUILTIN: OnceLock<Catalog> = OnceLock::new();
        BUILTIN.get_or_init(|| serde_json::from_str(include_str!("profiles.json")).expect("the built-in card Profiles"))
    }

    pub fn kind(&self, kind: &str) -> &Kind {
        static OTHER: OnceLock<Kind> = OnceLock::new();
        self.kinds.get(kind).unwrap_or_else(|| OTHER.get_or_init(Kind::default))
    }

    /// The Profiles there are for `kind`, the shared ones first.
    pub fn names(&self, kind: &str) -> Vec<String> {
        let mut names = Ladder { tables: &[&self.defs["generic"], &self.defs[kind]], ..Ladder::default() }.names();
        names.sort_by_key(|name| ROLES.iter().position(|role| role == name).unwrap_or(ROLES.len()));
        names
    }

    pub(super) fn resolve(&self, kind: &str, choices: &Choices) -> Resolution {
        let mine = choices.kinds.get(kind).map(Setting::profile);
        let ladder = Ladder {
            tables: &[&self.defs["generic"], &self.defs[kind]],
            defaults: Some(&self.defaults),
            subject: choices.subject,
            kind: mine.as_ref(),
            area: choices.area,
            instance: choices.instance,
        };
        ladder.resolve()
    }
}

/// What chooses a card's Profile over the built-in default.
#[derive(Debug, Clone, Copy, Default)]
pub struct Choices<'a> {
    /// A program's, for its own subject.
    pub subject: Option<&'a Setting>,
    /// The person's setting [`SETTING`].
    pub kinds: KindProfiles<'a>,
    /// The section's the card is in.
    pub area: Option<&'a Setting>,
    /// The card's own.
    pub instance: Option<&'a Setting>,
}

/// The value of [`SETTING`]: `convoy=Compact, cr=Detailed`.
#[derive(Debug, Clone, Copy, Default)]
pub struct KindProfiles<'a>(pub &'a str);

impl<'a> KindProfiles<'a> {
    fn iter(self) -> impl Iterator<Item = (&'a str, &'a str)> {
        let pair = |entry: &'a str| entry.split_once('=').map(|(kind, name)| (kind.trim(), name.trim()));
        self.0.split(',').filter_map(pair).filter(|(kind, name)| !kind.is_empty() && !name.is_empty())
    }

    pub fn get(self, kind: &str) -> Option<&'a str> {
        self.iter().find(|(of, _)| *of == kind).map(|(_, name)| name)
    }

    /// The setting with `kind`'s Profile changed, or put back to the default.
    pub fn with(self, kind: &str, name: Option<&str>) -> String {
        let mut entries: BTreeMap<&str, &str> = self.iter().collect();
        match name {
            Some(name) => drop(entries.insert(kind, name)),
            None => drop(entries.remove(kind)),
        }
        entries.iter().map(|(kind, name)| format!("{kind}={name}")).collect::<Vec<_>>().join(", ")
    }
}
