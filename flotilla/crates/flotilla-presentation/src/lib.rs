//! Presentation as data files beside the crate that declares the verbs it presents.
//!
//! - `verbs/<kind>.yaml`: one [`Presentation`] entry per native verb on `<kind>`, adding how the
//!   verb is shown and which rows it applies to.
//! - `views/<kind>.<name>.json`: a table's built-in view, a binnacle Layout document.
//!
//! The declaring crate's build script calls `flotilla_presentation_bake::bake`, which parses each
//! file into its type, fails the build on a malformed one, and writes it as deterministic CBOR
//! for the crate to include with [`baked!`]. The binary reads no files and parses no YAML.
//! `verbs/verbs.schema.json` at the repository root is [`schema_json`], checked in for editors.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How a verb takes the rows it is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Picks {
    /// The cursor row only.
    #[default]
    One,
    /// Any number of rows; the verb runs once per subject.
    Each,
    /// Any number of rows; the verb runs once with them all.
    Set,
}

impl Picks {
    pub const ALL: [Picks; 3] = [Picks::One, Picks::Each, Picks::Set];

    pub fn as_str(self) -> &'static str {
        match self {
            Picks::One => "one",
            Picks::Each => "each",
            Picks::Set => "set",
        }
    }
}

/// How one native verb is shown, and which rows it applies to: one entry of a
/// `verbs/<kind>.yaml` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Presentation {
    /// The native verb presented: `<kind>.<verb>`, where `<kind>` names the file.
    pub verb: String,
    /// The action's name; generated from the verb's name when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// One line saying what the action does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// The key that runs the action on the selected rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Where the action comes among its kind's, lowest first; those of one place go by name.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub order: i64,
    /// Whether a surface leaves the action out of what it offers a person, who can still call the
    /// verb by name: another of the kind's does the same for them.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unlisted: bool,
    /// Whether Enter on a row runs this verb; at most one per kind.
    #[serde(default, skip_serializing_if = "is_false")]
    pub default: bool,
    /// How the verb takes the rows it is offered.
    #[serde(default)]
    pub picks: Picks,
    /// Conditions over the subject's row, all of which must hold for the action to show:
    /// `.<column> <operator> <literal>`, one per line. A hint, re-checked by the route against
    /// the subject's current row, never an authorisation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when: Vec<String>,
    /// Conditions as `when`'s that must also hold for the action to show to a person, for a verb
    /// a person and a crew each run on subjects of their own. Not every table of the kind need
    /// have the column: a row without it still shows the action.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub person_when: Vec<String>,
    /// The question asked before the verb runs; `{column}` is filled from the subject's row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
    /// How subject parameters are picked, by parameter name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ParamPresentation>,
}

/// How a subject parameter's picker offers rows (binnacle#289 ruling 8 addendum).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParamPresentation {
    /// The described table the picker shows; the subject kind's root table when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_view: Option<String>,
    /// A clause in the table `where` language narrowing the picked kind's rows. It may read
    /// `row.subject`, the address of the row the verb was invoked on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_where: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

impl Presentation {
    /// An entry for `verb` saying nothing beyond its name.
    pub fn new(verb: impl Into<String>) -> Self {
        Self {
            verb: verb.into(),
            label: None,
            help: None,
            key: None,
            order: 0,
            unlisted: false,
            default: false,
            picks: Picks::One,
            when: Vec::new(),
            person_when: Vec::new(),
            confirm: None,
            params: BTreeMap::new(),
        }
    }

    /// The columns `confirm` names, as `{column}`.
    pub fn confirm_columns(&self) -> Vec<&str> {
        let mut columns = Vec::new();
        let mut rest = self.confirm.as_deref().unwrap_or_default();
        while let Some((_, after)) = rest.split_once('{') {
            let Some((column, after)) = after.split_once('}') else { break };
            columns.push(column);
            rest = after;
        }
        columns
    }
}

/// One baked `verbs/<kind>.yaml`: the kind and its entries as CBOR.
pub type BakedVerbs = (&'static str, &'static [u8]);

/// The entries of baked verb files.
pub fn presentations(files: &[BakedVerbs]) -> Vec<Presentation> {
    files
        .iter()
        .flat_map(|(kind, bytes)| {
            flotilla_cbor::from_slice::<Vec<Presentation>>(bytes, &flotilla_cbor::DEFAULT_LIMITS)
                .unwrap_or_else(|error| panic!("the baked verbs/{kind}.yaml does not decode: {error}"))
        })
        .collect()
}

/// Decodes a baked view as `T`, the Layout type the reader uses.
pub fn view<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    flotilla_cbor::from_slice(bytes, &flotilla_cbor::DEFAULT_LIMITS).map_err(|error| error.to_string())
}

/// Includes the files the crate's build script baked: `VERBS`, a [`BakedVerbs`] per verb file,
/// and `VIEWS`, a `(kind, name, layout CBOR)` per view file.
#[macro_export]
macro_rules! baked {
    () => {
        include!(concat!(env!("OUT_DIR"), "/presentation.rs"));
    };
}

/// The JSON Schema of a `verbs/<kind>.yaml` file, as checked in at `verbs/verbs.schema.json`:
/// pretty-printed with a final newline.
pub fn schema_json() -> String {
    let schema = schemars::schema_for!(Vec<Presentation>);
    let mut text = serde_json::to_string_pretty(&schema).expect("a schema writes as JSON");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: the checked-in schema is the one the types generate, so an edited type without
    // a regenerated schema fails here. Regenerate with
    // `FLOTILLA_WRITE_SCHEMA=1 buck2 test //flotilla:flotilla-presentation-unittest`.
    #[test]
    fn the_checked_in_schema_is_current() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../verbs/verbs.schema.json");
        let generated = schema_json();
        if std::env::var_os("FLOTILLA_WRITE_SCHEMA").is_some() {
            std::fs::write(path, &generated).expect("write the schema");
        }
        let checked_in = std::fs::read_to_string(path).unwrap_or_default();
        assert!(checked_in == generated, "verbs/verbs.schema.json is stale; regenerate it with FLOTILLA_WRITE_SCHEMA=1");
    }

    #[test]
    fn confirm_names_the_columns_it_fills() {
        let entry = Presentation { confirm: Some("Abandon {metadata.name} of {spec.project_ref}?".into()), ..Presentation::new("a.b") };
        assert_eq!(entry.confirm_columns(), ["metadata.name", "spec.project_ref"]);
        assert!(Presentation::new("a.b").confirm_columns().is_empty());
    }
}
