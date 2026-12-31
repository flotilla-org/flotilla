//! What a verb asks before it runs: the one rule for every host.

use rigging_verbs::{Effect, Fields, Verb, confirm_text};

use crate::percent::decoded;
use crate::source::VerbTarget;

/// The columns of a subject's table that hold its name, as confirm templates
/// write them.
const NAME_COLUMNS: [&str; 2] = ["{metadata.name}", "{name}"];

/// What `verb` asks before it runs on the subject whose own row is `row`:
/// `None` for nothing.
pub fn question(verb: &Verb, row: &Fields) -> Option<String> {
    match own_template(verb) {
        Some(_) => confirm_text(verb, row),
        None => unasked(verb, None),
    }
}

/// The confirm template of `verb`'s Row Action, for the Grid to fill from the
/// row's cells: `None` where it asks nothing.
pub(crate) fn template(verb: &Verb) -> Option<String> {
    (own_template(verb).map(String::from)).or_else(|| unasked(verb, None))
}

impl VerbTarget {
    /// What `verb` asks before it runs on this, for row `row`: `None` for
    /// nothing.
    pub fn question(&self, verb: &Verb, row: &Fields) -> Option<String> {
        match self.about {
            true => self.about_question(verb),
            false => question(verb, row),
        }
    }

    /// What `verb` asks where the row is only about its subject. The template
    /// names columns of the subject's table, which the row lacks or holds for
    /// something else, so the address gives the name, and a template naming
    /// any other column gives way to a plain question.
    pub(crate) fn about_question(&self, verb: &Verb) -> Option<String> {
        let value = (rigging_address::parts(&self.address).rev())
            .find(|(kind, _)| *kind == verb.subject)
            .map_or(self.address.as_str(), |(_, value)| value);
        let name = decoded(value).unwrap_or_else(|| value.to_owned());
        let Some(template) = own_template(verb) else {
            return unasked(verb, Some(&name));
        };
        let named = |with: &str| {
            (NAME_COLUMNS.iter()).fold(template.to_owned(), |asks, column| {
                asks.replace(column, with)
            })
        };
        Some(match named("").contains('{') {
            true => plain(verb, Some(&name)),
            false => named(&name),
        })
    }
}

/// The question `verb`'s server gave, an empty one being none.
fn own_template(verb: &Verb) -> Option<&str> {
    verb.confirm.as_deref().filter(|asks| !asks.is_empty())
}

/// What `verb` asks though its server gave no question: one that destroys
/// something always asks, with its help where it has any.
fn unasked(verb: &Verb, name: Option<&str>) -> Option<String> {
    let help = verb.help.clone().filter(|help| !help.is_empty());
    (verb.effect == Effect::Destructive).then(|| help.unwrap_or_else(|| plain(verb, name)))
}

fn plain(verb: &Verb, name: Option<&str>) -> String {
    match name {
        Some(name) => format!("{} {name}?", verb.label),
        None => format!("{}?", verb.label),
    }
}
