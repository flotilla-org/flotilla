//! What a Described Table's rows are about besides their own subject, and
//! the parameters a row gives the verbs of it.

use std::collections::BTreeMap;

use rigging_verbs::Verb;
use serde_json::{Map, Value as Json};

use crate::message::Field;
use crate::percent::decoded;
use crate::source::VerbTarget;

/// The columns of a subject's table that hold its name, as confirm templates
/// write them.
const NAME_COLUMNS: [&str; 2] = ["{metadata.name}", "{name}"];

/// Another subject each row is about, from the description's `about`: the
/// address kind of what `field` holds. A row offers that kind's verbs as
/// well as its own subject's, and they run on the address in `field`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    pub kind: String,
    pub field: String,
    /// What the row gives the kind's verbs, by parameter name. A verb takes
    /// those of its parameters named here from the row and does not ask for
    /// them; a row that lacks one the verb requires does not offer the verb.
    pub fills: BTreeMap<String, Fill>,
}

/// A parameter's value read from an address in the row: the decoded value of
/// the `segment` segment of the address in `field`, where that address lies
/// within the one the row is about (`coder`, for segment `role` of
/// `convoy:c/role:coder` about `convoy:c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fill {
    pub field: String,
    pub segment: String,
}

impl About {
    /// Reads one of a schema's `about`. One without a kind, or whose field
    /// the table lacks, is none, and so is a fill naming a missing field.
    pub(crate) fn from_json(json: &Json, fields: &[Field]) -> Option<About> {
        let text = |of: &Json, name: &str| {
            let text = of.get(name).and_then(Json::as_str)?;
            (!text.is_empty()).then(|| text.to_owned())
        };
        let field = |of: &Json| {
            let name = text(of, "field")?;
            fields.iter().any(|f| f.name == name).then_some(name)
        };
        let fill = |fill: &Json| {
            Some(Fill {
                field: field(fill)?,
                segment: text(fill, "segment")?,
            })
        };
        Some(About {
            kind: text(json, "kind")?,
            field: field(json)?,
            fills: (json.get("fills").and_then(Json::as_object).into_iter())
                .flatten()
                .filter_map(|(param, given)| Some((param.clone(), fill(given)?)))
                .collect(),
        })
    }

    pub(crate) fn to_json(&self) -> Json {
        let mut about = serde_json::json!({"kind": self.kind, "field": self.field});
        if !self.fills.is_empty() {
            let fills: Map<String, Json> = (self.fills.iter())
                .map(|(param, fill)| {
                    let fill = serde_json::json!({"field": fill.field, "segment": fill.segment});
                    (param.clone(), fill)
                })
                .collect();
            about["fills"] = Json::Object(fills);
        }
        about
    }
}

impl Fill {
    /// Its value in `address`, for a row about `about`.
    pub(crate) fn read(&self, address: &str, about: &str) -> Option<String> {
        rigging_address::parts(rigging_address::below(address, about)?)
            .find(|(kind, _)| *kind == self.segment)
            .and_then(|(_, value)| decoded(value))
    }
}

impl VerbTarget {
    /// What `verb` asks before it runs on this, where it is what the row is
    /// about: `None` for the row's own subject, whose cells fill the confirm
    /// template, and for a verb that asks nothing. The template names columns
    /// of its subject's table, which the row lacks or holds for something
    /// else, so the address gives the name, and a template naming any other
    /// column gives way to a plain question.
    pub fn question(&self, verb: &Verb) -> Option<String> {
        let template = verb.confirm.as_ref().filter(|_| self.about)?;
        let value = (rigging_address::parts(&self.address).rev())
            .find(|(kind, _)| *kind == verb.subject)
            .map_or(self.address.as_str(), |(_, value)| value);
        let name = decoded(value).unwrap_or_else(|| value.to_owned());
        let named = |with: &str| {
            (NAME_COLUMNS.iter()).fold(template.clone(), |asks, column| asks.replace(column, with))
        };
        Some(match named("").contains('{') {
            true => format!("{} {name}?", verb.label),
            false => named(&name),
        })
    }
}
