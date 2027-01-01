//! The catalogue: rows of a service's `verbs` table and its `verbs_params`
//! child, kept as the caller's watches report them.
use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::{Fields, legacy::When};

/// What running a verb does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Read,
    Write,
    Destructive,
}

/// How a verb takes its subjects: exactly one, once for each, or once for
/// the whole set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Picks {
    One,
    Each,
    Set,
}

/// One row of the `verbs` table.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Verb {
    /// `<kind>.<verb>`, the key.
    pub name: String,
    /// The ADR 0066 address kind the verb acts on.
    pub subject: String,
    pub label: String,
    pub help: Option<String>,
    pub key: Option<String>,
    pub default: bool,
    pub effect: Effect,
    pub idempotent: bool,
    pub picks: Picks,
    /// The conditions over a subject's row that must all hold.
    #[serde(rename = "when")]
    pub conditions: Vec<When>,
    /// Only a crew can run it: it acts as the crew that calls it.
    #[serde(default)]
    pub crew_only: bool,
    /// The conditions that must also hold for a person to run it ([`crate::for_person`]).
    #[serde(default)]
    pub person_when: Vec<When>,
    /// Where it comes among its subject's, lowest first.
    #[serde(default)]
    pub order: i64,
    /// Offered to no person, who can still call it by name.
    #[serde(default)]
    pub unlisted: bool,
    /// A template whose `{column}`s are filled from the subject's row.
    pub confirm: Option<String>,
    /// The columns `when` reads.
    pub reads: Vec<String>,
    pub result_subject: Option<String>,
    pub source: String,
    /// Why the verb failed the daemon's load check; the route refuses to run it.
    pub broken: Option<String>,
}

/// One row of `verbs_params`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Param {
    /// The verb's name.
    pub verb: String,
    pub name: String,
    pub label: String,
    /// `string`, `text`, `integer`, `number`, `bool`, `enum`, or a subject's
    /// address kind.
    #[serde(rename = "type")]
    pub ty: String,
    pub required: bool,
    pub default: Option<String>,
    /// An `enum` parameter's choices.
    pub options: Option<Vec<String>>,
    pub pick_view: Option<String>,
    pub pick_where: Option<String>,
}

/// Something the catalogue set aside, for the caller to report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// A kind has more than one `default` verb: `kept` is the first by name,
    /// and `ignored` is not treated as the default.
    ExtraDefault { kind: String, kept: String, ignored: String },
}

/// Whether a person is offered `verb` at all.
fn offered(verb: &Verb) -> bool {
    !verb.crew_only && !verb.unlisted
}

/// Every verb and parameter the watched tables hold.
#[derive(Debug, Clone, Default)]
pub struct Catalogue {
    verbs: BTreeMap<String, Verb>,
    params: BTreeMap<(String, String), Param>,
}

impl Catalogue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces a `verbs` row, keyed by its `name`.
    pub fn upsert_verb(&mut self, row: Fields) -> Result<(), serde_json::Error> {
        let verb: Verb = serde_json::from_value(Value::Object(row))?;
        self.verbs.insert(verb.name.clone(), verb);
        Ok(())
    }

    pub fn delete_verb(&mut self, name: &str) {
        self.verbs.remove(name);
    }

    /// Adds or replaces a `verbs_params` row, keyed by `(verb, name)`.
    pub fn upsert_param(&mut self, row: Fields) -> Result<(), serde_json::Error> {
        let param: Param = serde_json::from_value(Value::Object(row))?;
        self.params.insert((param.verb.clone(), param.name.clone()), param);
        Ok(())
    }

    pub fn delete_param(&mut self, verb: &str, name: &str) {
        self.params.remove(&(verb.to_owned(), name.to_owned()));
    }

    pub fn verb(&self, name: &str) -> Option<&Verb> {
        self.verbs.get(name)
    }

    /// The verbs whose subject is `kind` to offer a person, in their order, then by name.
    pub fn verbs_for(&self, kind: &str) -> impl Iterator<Item = &Verb> {
        let mut verbs: Vec<_> = self.verbs.values().filter(|verb| verb.subject == kind && offered(verb)).collect();
        verbs.sort_by_key(|verb| verb.order);
        verbs.into_iter()
    }

    /// `verb`'s parameters, by name: the table holds no declaration order.
    pub fn params<'a>(&'a self, verb: &'a str) -> impl Iterator<Item = &'a Param> {
        self.params.values().filter(move |param| param.verb == verb)
    }

    /// `kind`'s default verb: the first by name of those marked `default`.
    pub fn default_for(&self, kind: &str) -> Option<&Verb> {
        self.defaults().find(|verb| verb.subject == kind)
    }

    fn defaults(&self) -> impl Iterator<Item = &Verb> {
        self.verbs.values().filter(|verb| verb.default && offered(verb))
    }

    /// Every default after the first of its kind.
    pub fn notes(&self) -> Vec<Note> {
        let mut kept: BTreeMap<&str, &str> = BTreeMap::new();
        let mut notes = Vec::new();
        for verb in self.defaults() {
            match kept.get(verb.subject.as_str()) {
                Some(first) => {
                    notes.push(Note::ExtraDefault { kind: verb.subject.clone(), kept: (*first).to_owned(), ignored: verb.name.clone() })
                }
                None => {
                    kept.insert(&verb.subject, &verb.name);
                }
            }
        }
        notes
    }
}
