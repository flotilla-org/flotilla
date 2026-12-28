//! What a provider gives the whole of, so that a subject it doesn't name is
//! gone rather than not known yet. Being connected doesn't say so: a table
//! cut at its row limit is read to its end, and still leaves rows out.
//!
//! It comes among the provider's facts, as a patch of the entity
//! [`system::PROVIDER`], since its place among them matters: less must be
//! said before the facts that go for being left out, and more only after
//! the facts it is said of.

use std::collections::BTreeSet;

use crate::presentation::system;
use crate::{EntityRef, MetadataPatch, MetadataTarget, MetadataValue, MetadataValueUpdate};

const ONLY: &str = ".lists";
const ALL_BUT: &str = ".lists-all-but";

/// The kinds of subject a provider names every one of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listed {
    Only(BTreeSet<String>),
    AllBut(BTreeSet<String>),
}

impl Listed {
    /// Of a provider still being read.
    pub fn nothing() -> Listed {
        Listed::Only(BTreeSet::new())
    }

    pub fn all_of(&self, kind: &str) -> bool {
        match self {
            Listed::Only(kinds) => kinds.contains(kind),
            Listed::AllBut(kinds) => !kinds.contains(kind),
        }
    }

    /// The kinds both list whole.
    pub fn and(&self, other: &Listed) -> Listed {
        match (self, other) {
            (Listed::AllBut(a), Listed::AllBut(b)) => Listed::AllBut(a | b),
            (Listed::Only(kinds), listed) | (listed, Listed::Only(kinds)) => {
                Listed::Only(kinds.iter().filter(|kind| listed.all_of(kind)).cloned().collect())
            }
        }
    }

    pub fn patch(&self, source: &str) -> MetadataPatch {
        let (key, kinds) = match self {
            Listed::Only(kinds) => (ONLY, kinds),
            Listed::AllBut(kinds) => (ALL_BUT, kinds),
        };
        let value = MetadataValue::StringList(kinds.iter().cloned().collect());
        MetadataPatch {
            target: MetadataTarget::Entity(EntityRef::new("", system::PROVIDER, "")),
            source_id: source.into(),
            set: [(key.to_owned(), MetadataValueUpdate { value, ttl_ms: None, precedence: None, ordinal: None })].into(),
            unset: vec![],
        }
    }

    /// What `patch` says a provider lists, if that is what it is about.
    pub(crate) fn said(patch: &MetadataPatch) -> Option<Listed> {
        if !matches!(&patch.target, MetadataTarget::Entity(entity) if entity.kind == system::PROVIDER) {
            return None;
        }
        let kinds = |key| match patch.set.get(key).map(|update| &update.value) {
            Some(MetadataValue::StringList(kinds)) => Some(kinds.iter().cloned().collect()),
            _ => None,
        };
        Some(kinds(ONLY).map(Listed::Only).or_else(|| kinds(ALL_BUT).map(Listed::AllBut)).unwrap_or_else(Listed::nothing))
    }
}
