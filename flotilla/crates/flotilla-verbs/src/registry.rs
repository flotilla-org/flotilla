//! The verbs a composition root collects. Each crate that performs verbs' effects exposes a
//! `register_verbs(&mut VerbRegistry, …)` taking the ports its handlers need, and the composition
//! root calls each, as it calls `register_crew` for kinds. Each also presents
//! its verbs from the files its build script baked. The crate owning a subject kind registers its
//! [`SubjectTable`] here too.
use std::fmt;

use flotilla_schema::Table;
use rigging_verbs_serve as serve;
use serve::{Kind, NativeVerb, Presentation};

use crate::{Flotilla, SubjectTable, Verb};

/// A second registration of a verb name, a presentation entry or a subject kind: a programming
/// error in the declaring crates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Duplicate {
    Verb(serve::Duplicate),
    Subject(Kind<'static>),
}

impl From<serve::Duplicate> for Duplicate {
    fn from(duplicate: serve::Duplicate) -> Self {
        Self::Verb(duplicate)
    }
}

impl fmt::Display for Duplicate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Verb(duplicate) => duplicate.fmt(formatter),
            Self::Subject(kind) => write!(formatter, "the `{kind}` subject table is registered twice"),
        }
    }
}

impl std::error::Error for Duplicate {}

/// The registered verbs and their presentation, and the tables of their subjects, each kind once.
#[derive(Clone, Default)]
pub struct VerbRegistry {
    verbs: serve::VerbRegistry<Flotilla>,
    subjects: Vec<SubjectTable>,
    listings: Vec<Table>,
}

impl VerbRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `verb`. A name registered twice is refused.
    pub fn register(&mut self, verb: impl NativeVerb<Params: Verb>) -> Result<(), Duplicate> {
        Ok(self.verbs.register(verb)?)
    }

    /// Adds presentation entries, as a crate's baked `verbs/*.yaml` hold them. A verb presented
    /// twice is refused.
    pub fn present(&mut self, entries: impl IntoIterator<Item = Presentation>) -> Result<(), Duplicate> {
        Ok(self.verbs.present(entries)?)
    }

    /// Registers the table serving `subject.kind`'s rows. A kind registered twice is refused.
    pub fn register_subject(&mut self, subject: SubjectTable) -> Result<(), Duplicate> {
        if self.subjects.iter().any(|registered| registered.kind == subject.kind) {
            return Err(Duplicate::Subject(subject.kind));
        }
        self.subjects.push(subject);
        Ok(())
    }

    /// Registers a table that lists subjects of a kind another table serves, as its own declaration
    /// says. Clients offer the kind's verbs on its rows, so a confirm may name its columns.
    pub fn register_listing(&mut self, listing: Table) {
        self.listings.push(listing);
    }

    /// The registered subject tables, in registration order.
    pub fn subjects(&self) -> &[SubjectTable] {
        &self.subjects
    }

    /// The verbs, for the catalog, and the other tables of subjects
    /// ([`VerbRegistry::register_listing`]).
    pub fn into_verbs(self) -> (serve::VerbRegistry<Flotilla>, Vec<Table>) {
        (self.verbs, self.listings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: one table serves a kind's subjects; a second registration of the kind is
    // refused and the first is kept.
    #[test]
    fn a_subject_kind_is_registered_once() {
        let table = |table| SubjectTable { kind: Kind::new("convoy"), table, address: |_| None, described: &[], parent: None };
        let mut registry = VerbRegistry::new();
        registry.register_subject(table("convoys")).unwrap();
        assert_eq!(registry.register_subject(table("other")), Err(Duplicate::Subject(Kind::new("convoy"))));
        assert_eq!(registry.subjects().iter().map(|subject| subject.table).collect::<Vec<_>>(), ["convoys"]);
    }
}
