//! What a convoy start would use, where each value comes from, and what it would refuse: the
//! answer to `convoy.preview`, worked out by the start's own resolution.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConvoyPreview {
    /// Whether a start of the same request would be admitted now, as far as the preview checks.
    pub ready: bool,
    pub fields: Vec<PreviewField>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refusals: Vec<PreviewRefusal>,
    /// What a start checks that the preview does not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchecked: Vec<String>,
}

impl ConvoyPreview {
    pub fn field(&self, name: &str, role: Option<&str>) -> Option<&PreviewField> {
        self.fields.iter().find(|field| field.name == name && field.role.as_deref() == role)
    }
}

/// One thing a start settles: its value, where the value comes from, and what else it could be.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PreviewField {
    /// `project`, `workflow`, `harness`, `model`, `shape`, `placement`, `escalation_reason`,
    /// `account`, `surface`, `needs`, `promises`, `features`, `title`, or `inputs.<name>` for each
    /// workflow input.
    pub name: String,
    /// The crew role a per-role field is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The capability a request names to choose the role's agent: `--agent <capability>=...`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    pub label: String,
    /// An input's type: `text`, `choice` or `flag`.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub input_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The value a start would use: null while a draw leaves more than one option, or while
    /// nothing sets it.
    pub value: serde_json::Value,
    /// For a placement whose value is settled: its option's `machine` and `sandbox`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<bool>,
    pub source: PreviewSource,
    /// A draw's options and the chance of each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub odds: Vec<PreviewOdds>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PreviewOption>,
    /// What the request sent for this field that changes nothing, or what is not known of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Where a field's value comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewSource {
    pub kind: SourceKind,
    /// The layer it comes from, where it has a name: a project, a CrewDefaults record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Why a computed value is what it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// The request chose it.
    Request,
    Project,
    Fleet,
    Workflow,
    Builtin,
    Computed,
    /// The start draws it; the field's odds say from what.
    Draw,
    #[default]
    Unset,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewOdds {
    pub value: String,
    pub chance: f64,
}

/// A value a field could take.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PreviewOption {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// For a workflow: whether it is offered to a person starting a convoy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offered: Option<bool>,
    /// Each choice of the request this option does not go with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clashes: Vec<PreviewClash>,
    /// Why a start choosing this option would be refused now, whatever else it chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// What stands behind `refused`, a line each. For a model: every harness that runs it, and why
    /// it can't be used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    /// Why no draw settles on this option, though a start may choose it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub never_drawn: Option<String>,
    /// For a model: the harness that goes with it where a start chooses the model and no harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// For a placement: the name people know its machine by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// For a placement: whether the work runs in a sandbox there, or on the machine itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewClash {
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub reason: String,
}

/// What a start would refuse now, in the start's own words, tied to its field where it has one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewRefusal {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub reason: String,
    /// The reason in one line for a person, where the start's own words are more than that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// What stands behind `summary`, a line each: every machine, and why it does not take it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
}
