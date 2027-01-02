//! The document `flotilla convoy preview --json` prints, as much of it as the picker shows.

use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
pub struct Preview {
    pub ready: bool,
    pub fields: Vec<Field>,
    #[serde(default)]
    pub refusals: Vec<Refusal>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Field {
    pub name: String,
    pub role: Option<String>,
    pub capability: Option<String>,
    pub label: String,
    #[serde(rename = "type")]
    pub input_type: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
    pub description: Option<String>,
    #[serde(default)]
    pub value: Value,
    /// For a placement: its option's `machine` and `sandbox`, while its value is settled.
    pub machine: Option<String>,
    pub sandbox: Option<bool>,
    pub source: Source,
    #[serde(default)]
    pub odds: Vec<Odds>,
    #[serde(default)]
    pub options: Vec<Offer>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Source {
    pub kind: SourceKind,
    pub name: Option<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Request,
    Project,
    Fleet,
    Workflow,
    Builtin,
    Computed,
    Draw,
    Unset,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Odds {
    pub value: String,
    pub chance: f64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Offer {
    pub value: String,
    pub label: Option<String>,
    pub help: Option<String>,
    pub prompt: Option<String>,
    pub offered: Option<bool>,
    #[serde(default)]
    pub clashes: Vec<Clash>,
    pub refused: Option<String>,
    /// What stands behind `refused`, by line.
    #[serde(default)]
    pub details: Vec<String>,
    /// Why no draw settles on it, though it can be chosen.
    pub never_drawn: Option<String>,
    /// For a model: the harness that goes with it.
    pub harness: Option<String>,
    /// For a placement: the machine's own name, and whether the work runs in a sandbox there.
    /// An older flotilla gives neither.
    pub machine: Option<String>,
    pub sandbox: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Clash {
    pub field: String,
    pub role: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Refusal {
    pub field: Option<String>,
    pub role: Option<String>,
    pub reason: String,
    /// The reason in one line, where flotilla has more than that to say; and the rest, by line.
    pub summary: Option<String>,
    #[serde(default)]
    pub details: Vec<String>,
}

impl Refusal {
    pub fn said(&self) -> &str {
        self.summary.as_deref().unwrap_or(&self.reason)
    }
}

pub fn read(document: &str) -> Result<Preview, String> {
    serde_json::from_str(document).map_err(|error| format!("its answer could not be read: {error}"))
}

impl Preview {
    pub fn workflows(&self) -> Option<&Field> {
        self.fields.iter().find(|field| field.name == "workflow")
    }

    pub fn field(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|field| field.key().as_deref() == Some(key))
    }

    /// The field `refusal` is about.
    pub fn refused_field(&self, refusal: &Refusal) -> Option<&Field> {
        let name = refusal.field.as_deref()?;
        self.fields.iter().find(|field| field.name == name && (refusal.role.is_none() || field.role == refusal.role))
    }
}

impl Field {
    /// What the picker keeps this field's choice under ([`super::Choices`]); none for one a start
    /// has no flag for.
    pub fn key(&self) -> Option<String> {
        match self.name.as_str() {
            "harness" | "model" => Some(format!("{}={}", self.name, self.capability.as_ref()?)),
            "account" => Some(format!("account={}", self.role.as_ref()?)),
            "workflow" | "shape" => None,
            name => Some(name.to_owned()),
        }
    }

    /// Its value where that is one text.
    pub fn text(&self) -> Option<String> {
        self.value.as_str().map(str::to_owned)
    }

    pub fn required(&self) -> bool {
        self.required == Some(true)
    }
}
