//! Row Actions across the boundary: catalogues and availability from JS,
//! the open row menu back to it. The shapes are hand-written in
//! `web/src/rowitems.ts`.

use std::collections::BTreeMap;

use binnacle_core::{
    ActionKind, ActionMark, ActionOrigin, Availability, Picks, RowAction, RowConfirm, RowMenu,
    RowMenuEntry,
};
use serde::{Deserialize, Serialize};

/// A Row Action as JS gives it: `{ id, kind, label, help?, key?, picks?,
/// confirm?, destructive?, default?, broken? }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireRowAction {
    pub id: String,
    pub kind: WireActionKind,
    pub label: String,
    #[serde(default)]
    pub help: Option<String>,
    #[serde(default)]
    pub key: Option<char>,
    #[serde(default)]
    pub picks: WirePicks,
    #[serde(default)]
    pub confirm: Option<String>,
    #[serde(default)]
    pub destructive: bool,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub broken: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireActionKind {
    Invoke,
    Open,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WirePicks {
    #[default]
    One,
    Each,
    Set,
}

/// `{ type: "available" }`, `{ type: "inapplicable", condition }` or `{
/// type: "broken", reason }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum WireAvailability {
    Available,
    Inapplicable { condition: String },
    Broken { reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WireOrigin {
    Source,
    Host,
}

/// One entry of the open row menu.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WireRowMenuEntry {
    pub id: String,
    pub kind: WireActionKind,
    pub label: String,
    /// The label with the condition or reason when greyed.
    pub text: String,
    pub help: Option<String>,
    pub key: Option<char>,
    pub destructive: bool,
    pub origin: WireOrigin,
    pub availability: WireAvailability,
    /// How many of the targets it is available for, of `targets`.
    pub applies: f64,
    pub targets: f64,
}

/// The open row menu: `{ row, cursor, answered, entries }`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WireRowMenu {
    pub row: u64,
    pub cursor: f64,
    pub answered: bool,
    pub entries: Vec<WireRowMenuEntry>,
}

/// An Action Mark: `{ type: "pending", progress? }` or `{ type: "failed",
/// reason }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum WireActionMark {
    Pending {
        #[serde(default)]
        progress: Option<String>,
    },
    Failed {
        reason: String,
    },
}

impl From<WireActionMark> for ActionMark {
    fn from(w: WireActionMark) -> Self {
        match w {
            WireActionMark::Pending { progress } => ActionMark::Pending { progress },
            WireActionMark::Failed { reason } => ActionMark::Failed { reason },
        }
    }
}

impl From<&ActionMark> for WireActionMark {
    fn from(m: &ActionMark) -> Self {
        match m.clone() {
            ActionMark::Pending { progress } => WireActionMark::Pending { progress },
            ActionMark::Failed { reason } => WireActionMark::Failed { reason },
        }
    }
}

/// A drawn row's Action Mark: `{ row, mark }`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WireRowMark {
    pub row: u64,
    pub mark: WireActionMark,
}

/// An origin's code: 0 the Table Source, 1 the host.
pub fn origin(code: u8) -> ActionOrigin {
    match code {
        1 => ActionOrigin::Host,
        _ => ActionOrigin::Source,
    }
}

impl From<WireRowAction> for RowAction {
    fn from(w: WireRowAction) -> Self {
        let mut action = match w.kind {
            WireActionKind::Invoke => RowAction::invoke(w.id, w.label),
            WireActionKind::Open => RowAction::open(w.id, w.label),
        };
        action = action
            .picks(match w.picks {
                WirePicks::One => Picks::One,
                WirePicks::Each => Picks::Each,
                WirePicks::Set => Picks::Set,
            })
            .destructive(w.destructive)
            .default_action(w.default);
        if let Some(help) = w.help {
            action = action.help(help);
        }
        if let Some(key) = w.key {
            action = action.key(key);
        }
        if let Some(confirm) = w.confirm {
            action = action.confirm(confirm);
        }
        if let Some(reason) = w.broken {
            action = action.broken(reason);
        }
        action
    }
}

impl From<WireAvailability> for Availability {
    fn from(w: WireAvailability) -> Self {
        match w {
            WireAvailability::Available => Availability::Available,
            WireAvailability::Inapplicable { condition } => {
                Availability::Inapplicable { condition }
            }
            WireAvailability::Broken { reason } => Availability::Broken { reason },
        }
    }
}

impl From<&Availability> for WireAvailability {
    fn from(a: &Availability) -> Self {
        match a.clone() {
            Availability::Available => WireAvailability::Available,
            Availability::Inapplicable { condition } => {
                WireAvailability::Inapplicable { condition }
            }
            Availability::Broken { reason } => WireAvailability::Broken { reason },
        }
    }
}

/// A row's answer from JS, an object from action id to availability.
pub fn answers(answer: BTreeMap<String, WireAvailability>) -> Vec<(String, Availability)> {
    (answer.into_iter()).map(|(id, a)| (id, a.into())).collect()
}

impl From<&RowMenuEntry<'_>> for WireRowMenuEntry {
    fn from(e: &RowMenuEntry<'_>) -> Self {
        let a = e.action;
        WireRowMenuEntry {
            id: a.id.clone(),
            kind: match a.kind {
                ActionKind::Invoke => WireActionKind::Invoke,
                ActionKind::Open => WireActionKind::Open,
            },
            label: a.label.clone(),
            text: e.text(),
            help: a.help.clone(),
            key: a.key,
            destructive: a.destructive,
            origin: match e.origin {
                ActionOrigin::Source => WireOrigin::Source,
                ActionOrigin::Host => WireOrigin::Host,
            },
            availability: (&e.availability).into(),
            applies: e.applies as f64,
            targets: e.targets as f64,
        }
    }
}

impl From<&RowMenu<'_>> for WireRowMenu {
    fn from(m: &RowMenu<'_>) -> Self {
        WireRowMenu {
            row: m.row.0,
            cursor: m.cursor as f64,
            answered: m.answered,
            entries: m.entries.iter().map(WireRowMenuEntry::from).collect(),
        }
    }
}

/// The Confirming prompt: `{ label, destructive, targets, lines }`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WireRowConfirm {
    pub label: String,
    pub destructive: bool,
    pub targets: Vec<u64>,
    pub lines: Vec<String>,
}

impl WireRowConfirm {
    /// `prompt` with its lines filled by `cell`.
    pub fn new(
        prompt: &RowConfirm<'_>,
        cell: impl FnMut(binnacle_core::Key, &str) -> Option<String>,
    ) -> Self {
        WireRowConfirm {
            label: prompt.action.label.clone(),
            destructive: prompt.action.destructive,
            targets: prompt.targets.iter().map(|k| k.0).collect(),
            lines: prompt.lines(cell),
        }
    }
}
