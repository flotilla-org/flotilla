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

use std::{
    collections::BTreeMap,
    fmt,
    hash::{Hash, Hasher},
};

use serde::{Deserialize, Serialize};

/// A non-negative weight, multiplier or probability. Compared and hashed by its bits, so a
/// document holding one is `Eq`.
#[derive(Clone, Copy, Debug, Default, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Weight(pub f64);

impl Weight {
    pub const ONE: Weight = Weight(1.0);

    pub fn value(self) -> f64 {
        self.0
    }
}

impl PartialEq for Weight {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl Eq for Weight {}

impl Hash for Weight {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

impl fmt::Display for Weight {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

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
