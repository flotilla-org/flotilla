//! The elements of a window, as an agent names, reads and acts on them.
//!
//! An element is addressed under its surface in one of two ways ([`ElementTarget`]): a ref names
//! one node and is never matched again to another; a selector names whatever matches it now, and
//! must match exactly one. What an action came to is said without overclaiming: [`Delivery`] is
//! what is known of the action itself, and [`Expected`] whether the state the caller asked for
//! was then seen.
use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::{PortholeError, display::Rect};

/// One node of one surface, for as long as the surface's ref table holds it: `e12`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ElementRef(pub u64);

impl fmt::Display for ElementRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "e{}", self.0)
    }
}

impl FromStr for ElementRef {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let digits = text.strip_prefix('e').ok_or(())?;
        let canonical = digits.bytes().all(|b| b.is_ascii_digit()) && !digits.starts_with('0');
        if !canonical {
            return Err(());
        }
        digits.parse().map(Self).map_err(|_| ())
    }
}

impl Serialize for ElementRef {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ElementRef {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse()
            .map_err(|()| serde::de::Error::custom(format!("`{text}` is not an element ref such as e12")))
    }
}

/// What the `element` segment of an address names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ElementTarget {
    Ref(ElementRef),
    Selector(String),
}

impl From<&str> for ElementTarget {
    fn from(text: &str) -> Self {
        text.parse().map_or_else(|()| Self::Selector(text.to_owned()), Self::Ref)
    }
}

impl fmt::Display for ElementTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ref(reference) => reference.fmt(f),
            Self::Selector(selector) => f.write_str(selector),
        }
    }
}

/// One element, as one row: its place is its parent and its position among its siblings.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ElementRow {
    #[serde(rename = "ref")]
    pub reference: ElementRef,
    pub parent: Option<ElementRef>,
    pub position: usize,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// A selector that matched this element alone when it was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    pub enabled: bool,
    pub focused: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
    /// `on`, `off` or `mixed`; none for an element that can't be checked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expanded: Option<bool>,
    /// In logical points from the window's top left.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Rect>,
    pub actions: Vec<String>,
}

/// A window's elements, each parent before its children and siblings in order.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ElementTree {
    pub elements: Vec<ElementRow>,
    /// Whether the window holds elements this read left out: there were too many, or one could
    /// not be told from another.
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ElementAction {
    Press,
    Set { value: String },
    Focus,
}

/// What is known of an action that was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Reading the element back showed it.
    Confirmed,
    /// The platform accepted it, and nothing more is known.
    Executed,
    /// It may or may not have happened.
    Uncertain,
}

/// Whether the state a caller expected after its action was seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expected {
    Satisfied,
    Unsatisfied,
    Unknown,
}

/// Why nothing was done.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalCode {
    InvalidSelector,
    NotFound,
    Ambiguous,
    /// The ref was never given out for this surface.
    UnknownRef,
    Removed,
    ProcessExited,
    ProcessRestarted,
    IdentityChanged,
    Evicted,
    Disabled,
    Unsupported,
}

/// An action or read that was not begun, and the elements the caller may have meant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub code: RefusalCode,
    #[serde(skip)]
    pub reason: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<ElementRef>,
}

impl Refusal {
    pub fn new(code: RefusalCode, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
            candidates: Vec::new(),
        }
    }

    pub fn with_candidates(mut self, candidates: Vec<ElementRef>) -> Self {
        self.candidates = candidates;
        self
    }
}

/// Why a read or an action has no result: it was not begun, or the platform failed. An action
/// that may have happened is never either; it is [`Delivery::Uncertain`].
#[derive(Debug)]
pub enum Stopped {
    Refused(Refusal),
    Failed(PortholeError),
}

impl From<Refusal> for Stopped {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<PortholeError> for Stopped {
    fn from(error: PortholeError) -> Self {
        Self::Failed(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_is_a_ref_only_in_its_one_spelling() {
        assert_eq!(ElementTarget::from("e12"), ElementTarget::Ref(ElementRef(12)));
        for selector in ["e", "e0", "e012", "e1x", "E1", "button[name='OK']"] {
            assert_eq!(ElementTarget::from(selector), ElementTarget::Selector(selector.to_owned()));
        }
        assert_eq!(serde_json::to_string(&ElementRef(12)).unwrap(), "\"e12\"");
    }
}
