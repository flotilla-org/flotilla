//! The weights admission draws each role's model and harness by (#4783, first slice of #1928).
//!
//! One document, stored whole as the `DispatchWeights` kind's inline CBOR, so its shape can change
//! without a schema change. Every shape here is provisional: what has to hold is an easily edited
//! surface whose effect on each draw can be seen.
//!
//! - `models`: per role capability (`code`, `review`, `governor`), absolute weights over
//!   harness-neutral model ids (`claude-opus-5-5`, `gpt-astra-6.3`).
//! - `features`: per feature name, multipliers over model ids. An absent model multiplies by 1; 0
//!   excludes it.
//! - `harnesses`: per harness, its weight and the models it runs, each with the id that harness
//!   spells it as.
//! - `surface_default`: which session shapes a draw keeps when no `--surface` pins one.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    resource::{ApiPaths, Resource},
    InputMeta, NoStatusPatch, ReplicationClass, ResourceError,
};

/// A non-negative weight, multiplier or probability. Compared by its bits, so a document holding
/// one is `Eq`.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Weight(pub f64);

impl PartialEq for Weight {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl Eq for Weight {}

/// Which session shapes a draw keeps when no `--surface` pins one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DispatchSurface {
    /// Shapes run in a terminal (`tui`).
    #[default]
    Cli,
    /// Shapes fed to Fearnought's agent view.
    AgentView,
    /// Any shape the harness has.
    Any,
}

/// One harness's row: its weight among the harnesses that run the drawn model, and each model it
/// runs, keyed by harness-neutral id, with the id this harness spells it as.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessWeights {
    pub weight: Weight,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, String>,
}

/// The whole weights document (#4783).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchWeightsSpec {
    /// Base rows: role capability → model id → absolute weight.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, BTreeMap<String, Weight>>,
    /// Feature rows: feature name → model id → multiplier.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub features: BTreeMap<String, BTreeMap<String, Weight>>,
    /// Harness name → its weight and the models it runs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harnesses: BTreeMap<String, HarnessWeights>,
    #[serde(default)]
    pub surface_default: DispatchSurface,
}

impl DispatchWeightsSpec {
    /// The weights admission draws by when the fleet has no DispatchWeights record (#1927's durable
    /// default per role, absorbed by #4783): the choices the retired seeded capability table made,
    /// each the only one its row allows. A spelling left empty runs the harness's default model.
    pub fn builtin() -> Self {
        let row = |model: &str| BTreeMap::from([(model.to_owned(), Weight(1.0))]);
        let harness = |models: &[(&str, &str)]| HarnessWeights {
            weight: Weight(1.0),
            models: models.iter().map(|(model, spelling)| ((*model).to_owned(), (*spelling).to_owned())).collect(),
        };
        Self {
            models: BTreeMap::from([
                ("code".to_owned(), row(CODEX_DEFAULT_MODEL)),
                ("review".to_owned(), row("claude-opus")),
                // The most judgment-concentrated, lowest-volume role gets the strongest planner (ADR 0030).
                ("governor".to_owned(), row("claude-fable")),
            ]),
            features: BTreeMap::new(),
            harnesses: BTreeMap::from([
                ("claude-code".to_owned(), harness(&[("claude-opus", "opus"), ("claude-fable", "fable")])),
                ("codex".to_owned(), harness(&[(CODEX_DEFAULT_MODEL, "")])),
            ]),
            surface_default: DispatchSurface::Cli,
        }
    }

    /// The base row of role capability `capability`, under its own name or the one it is an alias
    /// of (`coding` is `code`, `code-review` is `review`).
    pub fn base_row(&self, capability: &str) -> Option<(&str, &BTreeMap<String, Weight>)> {
        let canonical = canonical_capability(capability);
        self.models.get_key_value(capability).or_else(|| self.models.get_key_value(canonical)).map(|(name, row)| (name.as_str(), row))
    }

    /// The likeliest choice for `capability`: its heaviest model and the heaviest harness that
    /// runs it, ties to the first by name, as `(harness, spelling)`, an empty spelling being the
    /// harness's default. None for a capability with no row or no runnable model.
    pub fn likeliest(&self, capability: &str) -> Option<(&str, &str)> {
        let (_, row) = self.base_row(capability)?;
        let model = heaviest(
            row.iter()
                .filter(|(model, _)| self.harnesses.values().any(|harness| harness.models.contains_key(*model)))
                .map(|(model, weight)| (model.as_str(), weight.0)),
        )?;
        let harness = heaviest(
            self.harnesses
                .iter()
                .filter(|(_, harness)| harness.models.contains_key(model))
                .map(|(name, harness)| (name.as_str(), harness.weight.0)),
        )?;
        Some((harness, self.harnesses[harness].models[model].as_str()))
    }

    /// Refuses a weight that is negative or not finite.
    pub fn validate(&self) -> Result<(), String> {
        let check = |at: String, weight: &Weight| {
            if weight.0.is_finite() && weight.0 >= 0.0 {
                Ok(())
            } else {
                Err(format!("{at}: weight {} must be a finite number of at least 0", weight.0))
            }
        };
        for (table, rows) in [("models", &self.models), ("features", &self.features)] {
            for (row, cells) in rows {
                if row.trim().is_empty() {
                    return Err(format!("{table}: a row name must be nonempty"));
                }
                for (model, weight) in cells {
                    if model.trim().is_empty() {
                        return Err(format!("{table}.{row}: a model id must be nonempty"));
                    }
                    check(format!("{table}.{row}.{model}"), weight)?;
                }
            }
        }
        for (name, harness) in &self.harnesses {
            if name.trim().is_empty() {
                return Err("harnesses: a harness name must be nonempty".to_owned());
            }
            check(format!("harnesses.{name}"), &harness.weight)?;
            if harness.models.keys().any(|model| model.trim().is_empty()) {
                return Err(format!("harnesses.{name}: a model id must be nonempty"));
            }
        }
        Ok(())
    }
}

/// The neutral id of the model the built-in weights give codex: whatever codex runs by default.
pub const CODEX_DEFAULT_MODEL: &str = "codex-default";

/// The name of the fleet's DispatchWeights record.
pub const FLEET_WEIGHTS: &str = "fleet";

/// The capability `capability` is an alias of, or itself.
/// The first of the heaviest positive-weighted candidates.
fn heaviest<'a>(candidates: impl Iterator<Item = (&'a str, f64)>) -> Option<&'a str> {
    let mut best: Option<(&'a str, f64)> = None;
    for (name, weight) in candidates.filter(|(_, weight)| *weight > 0.0) {
        if best.is_none_or(|(_, heaviest)| weight > heaviest) {
            best = Some((name, weight));
        }
    }
    best.map(|(name, _)| name)
}

pub fn canonical_capability(capability: &str) -> &str {
    match capability {
        "coding" => "code",
        "code-review" => "review",
        other => other,
    }
}

impl DispatchSurface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::AgentView => "agent-view",
            Self::Any => "any",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "cli" => Ok(Self::Cli),
            "agent-view" => Ok(Self::AgentView),
            "any" => Ok(Self::Any),
            other => Err(format!("surface `{other}` is not one of cli, agent-view, any")),
        }
    }
}

/// The weights admission draws each role's model and harness by: one fleet-wide record named
/// [`FLEET_WEIGHTS`], edited through the table verbs (#4783).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchWeights;

impl Resource for DispatchWeights {
    type Spec = DispatchWeightsSpec;
    type Status = ();
    type StatusPatch = NoStatusPatch;
    const API_PATHS: ApiPaths =
        ApiPaths { group: "flotilla.work", version: crate::resource::API_VERSION, plural: "dispatchweights", kind: "DispatchWeights" };
    const REPLICATION_CLASS: ReplicationClass = ReplicationClass::Definitions;
    const QUERYABLE_FIELDS: &'static [&'static str] = &["metadata.name"];
    fn validate_spec(_meta: &InputMeta, spec: &Self::Spec) -> Result<(), ResourceError> {
        spec.validate().map_err(ResourceError::invalid)
    }
}

/// Where one of a convoy's features came from (#4783).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FeatureSource {
    /// One of the issue's labels at dispatch.
    Label,
    /// The dispatcher named it (`--feature`).
    Dispatcher,
}

impl FeatureSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Label => "label",
            Self::Dispatcher => "dispatcher",
        }
    }
}

/// One feature a convoy carries, fixed at admission.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ConvoyFeature {
    pub name: String,
    pub source: FeatureSource,
}

/// A convoy's features from its issues' labels and the dispatcher's `--feature`s, each name once:
/// a name both give is the dispatcher's. Names keep their first order.
pub fn convoy_features<'a>(labels: impl IntoIterator<Item = &'a str>, dispatcher: &[String]) -> Vec<ConvoyFeature> {
    let mut features: Vec<ConvoyFeature> = Vec::new();
    let mut add = |name: &str, source: FeatureSource| {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        match features.iter_mut().find(|feature| feature.name == name) {
            Some(held) if source == FeatureSource::Dispatcher => held.source = source,
            Some(_) => {}
            None => features.push(ConvoyFeature { name: name.to_owned(), source }),
        }
    };
    for label in labels {
        add(label, FeatureSource::Label);
    }
    for name in dispatcher {
        add(name, FeatureSource::Dispatcher);
    }
    features
}
