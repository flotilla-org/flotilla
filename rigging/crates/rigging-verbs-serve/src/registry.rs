//! The verbs a composition root collects: each crate declaring verbs registers them with the ports
//! their handlers need, and presents them.
use std::{fmt, sync::Arc};

use crate::{Handler, NativeVerb, Presentation, Service, Verb};

/// One registered verb: its handler, which carries its declaration, and its presentation.
pub struct Registered<S: Service> {
    pub handler: Arc<dyn Handler<S>>,
    pub presentation: Presentation,
}

/// A second registration of a verb name or a presentation entry: a programming error in the
/// declaring crates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Duplicate {
    Verb(&'static str),
    Presentation(String),
}

impl fmt::Display for Duplicate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Verb(name) => write!(formatter, "verb `{name}` is registered twice"),
            Self::Presentation(name) => write!(formatter, "verb `{name}` is presented twice"),
        }
    }
}

impl std::error::Error for Duplicate {}

/// What a registry holds once every declaring crate has filled it.
pub struct Verbs<S: Service> {
    /// Every registered verb, in registration order, each with its entry or, lacking one, an
    /// entry naming only the verb.
    pub verbs: Vec<Registered<S>>,
    /// Entries naming no registered verb.
    pub unmatched: Vec<Presentation>,
}

/// Native verbs by registration order, each name once, and their presentation entries, each verb
/// once.
pub struct VerbRegistry<S: Service> {
    verbs: Vec<Arc<dyn Handler<S>>>,
    presentations: Vec<Presentation>,
}

impl<S: Service> Default for VerbRegistry<S> {
    fn default() -> Self {
        Self { verbs: Vec::new(), presentations: Vec::new() }
    }
}

impl<S: Service> Clone for VerbRegistry<S> {
    fn clone(&self) -> Self {
        Self { verbs: self.verbs.clone(), presentations: self.presentations.clone() }
    }
}

impl<S: Service> VerbRegistry<S> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `verb`. A name registered twice is refused.
    pub fn register(&mut self, verb: impl NativeVerb<Params: Verb<Service = S>>) -> Result<(), Duplicate> {
        let handler: Arc<dyn Handler<S>> = Arc::new(verb);
        let name = handler.declaration().name;
        if self.verbs.iter().any(|registered| registered.declaration().name == name) {
            return Err(Duplicate::Verb(name));
        }
        self.verbs.push(handler);
        Ok(())
    }

    /// Adds presentation entries. A verb presented twice is refused.
    pub fn present(&mut self, entries: impl IntoIterator<Item = Presentation>) -> Result<(), Duplicate> {
        for entry in entries {
            if self.presentations.iter().any(|presented| presented.verb == entry.verb) {
                return Err(Duplicate::Presentation(entry.verb));
            }
            self.presentations.push(entry);
        }
        Ok(())
    }

    /// The registered verbs, each with its presentation, and the entries no verb claimed.
    pub fn into_verbs(self) -> Verbs<S> {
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
        Verbs { verbs, unmatched: presentations }
    }
}
