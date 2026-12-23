//! What a Described Table's rows are about besides their own subject, and
//! the parameters a row gives the verbs of it.

use std::collections::BTreeMap;

use serde_json::{Map, Value as Json};

use crate::message::Field;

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
        let within = address.strip_prefix(about)?.strip_prefix('/')?;
        within
            .split('/')
            .filter_map(|segment| segment.split_once(':'))
            .find(|(kind, _)| *kind == self.segment)
            .and_then(|(_, value)| decoded(value))
    }
}

/// A segment's value with its percent-encoding undone; `None` where that is
/// not text.
fn decoded(value: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'%' => {
                let mut digit = || char::from(rest.next()?).to_digit(16);
                (digit()? * 16 + digit()?) as u8
            }
            other => other,
        });
    }
    String::from_utf8(bytes).ok()
}
