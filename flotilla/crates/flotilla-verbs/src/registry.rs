//! The verbs a composition root collects. Each crate that performs verbs' effects exposes a
//! `register_verbs(&mut VerbRegistry, …)` taking the ports its handlers need, and the composition
//! root calls each, as it calls `register_crew` for kinds. Each also presents
//! its verbs from the files its build script baked. The crate owning a subject kind registers its
//! [`SubjectTable`] here too.
use std::{fmt, sync::Arc};

use flotilla_schema::Table;
use rigging_address::Kind;

use crate::{Handler, NativeVerb, Presentation, SubjectTable};

/// One registered verb: its handler, which carries its declaration, and its presentation.
#[derive(Clone)]
pub struct Registered {
    pub handler: Arc<dyn Handler>,
    pub presentation: Presentation,
}

/// A second registration of a verb name, a presentation entry or a subject kind: a programming
/// error in the declaring crates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Duplicate {
    Verb(&'static str),
    Presentation(String),
    Subject(Kind<'static>),
}

impl fmt::Display for Duplicate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Verb(name) => write!(formatter, "verb `{name}` is registered twice"),
            Self::Presentation(name) => write!(formatter, "verb `{name}` is presented twice"),
            Self::Subject(kind) => write!(formatter, "the `{kind}` subject table is registered twice"),
        }
    }
}

impl std::error::Error for Duplicate {}

/// What a registry holds once every declaring crate has filled it.
pub struct Verbs {
    /// Every registered verb, in registration order, each with its entry or, lacking one, an
    /// entry naming only the verb.
    pub verbs: Vec<Registered>,
    /// Entries naming no registered verb.
    pub unmatched: Vec<Presentation>,
    /// The other tables of subjects ([`VerbRegistry::register_listing`]).
    pub listings: Vec<Table>,
}

/// Native verbs by registration order, each name once; their presentation entries, each verb
/// once; and subject tables, each kind once.
#[derive(Clone, Default)]
pub struct VerbRegistry {
    verbs: Vec<Arc<dyn Handler>>,
    presentations: Vec<Presentation>,
    subjects: Vec<SubjectTable>,
    listings: Vec<Table>,
}

impl VerbRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `verb`. A name registered twice is refused.
    pub fn register(&mut self, verb: impl NativeVerb) -> Result<(), Duplicate> {
        let handler: Arc<dyn Handler> = Arc::new(verb);
        let name = handler.declaration().name;
        if self.verbs.iter().any(|registered| registered.declaration().name == name) {
            return Err(Duplicate::Verb(name));
        }
        self.verbs.push(handler);
        Ok(())
    }

    /// Adds presentation entries, as a crate's baked `verbs/*.yaml` hold them. A verb presented
    /// twice is refused.
    pub fn present(&mut self, entries: impl IntoIterator<Item = Presentation>) -> Result<(), Duplicate> {
        for entry in entries {
            if self.presentations.iter().any(|presented| presented.verb == entry.verb) {
                return Err(Duplicate::Presentation(entry.verb));
            }
            self.presentations.push(entry);
        }
        Ok(())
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

    /// The registered verbs, each with its presentation, and the entries no verb claimed.
    pub fn into_verbs(self) -> Verbs {
        let mut presentations = self.presentations;
        let verbs = self
            .verbs
            .into_iter()
            .map(|handler| {
                let name = handler.declaration().name;
                let presentation = match presentations.iter().position(|entry| entry.verb == name) {
                    Some(index) => presentations.remove(index),
                    None => Presentation::new(name),
                };
                Registered { handler, presentation }
            })
            .collect();
        Verbs { verbs, unmatched: presentations, listings: self.listings }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use serde::Deserialize;
    use serde_json::Value;

    use super::*;
    use crate::{Call, Verb};

    #[derive(Verb, Deserialize)]
    #[verb(name = "convoy.look", subject = "convoy", effect = "read")]
    struct Look {}

    struct Looked;

    #[async_trait]
    impl NativeVerb for Looked {
        type Params = Look;

        async fn run(&self, _call: Call<'_>, _params: &Look) -> Result<Option<Value>, crate::Failure> {
            Ok(None)
        }
    }

    // Behaviour: verbs and their entries from several declaring crates meet in
    // one registry, each name once; a verb without an entry is presented by its name alone, and an
    // entry naming no verb is set aside for the load check to report.
    #[test]
    fn verbs_and_entries_are_registered_once_and_matched_by_name() {
        let mut registry = VerbRegistry::new();
        registry.register(Looked).unwrap();
        assert_eq!(registry.register(Looked), Err(Duplicate::Verb("convoy.look")));
        let look = Presentation { label: Some("Look".into()), ..Presentation::new("convoy.look") };
        registry.present([look.clone(), Presentation::new("convoy.gone")]).unwrap();
        assert_eq!(registry.present([Presentation::new("convoy.look")]), Err(Duplicate::Presentation("convoy.look".into())));
        let Verbs { verbs, unmatched, .. } = registry.clone().into_verbs();
        assert_eq!(verbs.len(), 1);
        assert_eq!(verbs[0].presentation, look);
        assert_eq!(unmatched, [Presentation::new("convoy.gone")]);
        let mut bare = VerbRegistry::new();
        bare.register(Looked).unwrap();
        assert_eq!(bare.into_verbs().verbs[0].presentation, Presentation::new("convoy.look"));
    }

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
