//! The weights admission draws each role's model and harness by (#4783, first slice of #1928).
//!
//! One document, stored whole as the `DispatchWeights` kind's inline CBOR, so its shape can change
//! without a schema change. Every shape here is provisional: what has to hold is an easily edited
//! surface whose effect on each draw can be seen.
//!
//! - `models`: per role capability (`code`, `review`, `governor`), absolute weights over model
//!   families (`claude-opus`, `codex-default`), which no harness's own names appear in.
//! - `features`: per feature name, multipliers over families and the sentence saying when the
//!   feature applies (#5044). An absent family multiplies by 1; 0 excludes it.
//! - `harnesses`: per harness, its weight and the families it runs, each as that harness's own
//!   name for it, or a weighted set of its names, aliases or exact versions (#5044).
//! - `surface_default`: which session shapes a draw keeps when no `--surface` pins one.
//! - `reserve_percent`: the share of any usage window an account keeps back; an account with
//!   less left takes no new crews (#5046).
//! - `at_limit`: what happens to a crew whose account reaches its usage limit, `ask` (the
//!   default) or `move` (#5046).
//!
//! A document in the #4783 shape (each family one name, each feature row bare multipliers) reads
//! and writes back unchanged: a family with one name and a feature row with no sentence are
//! written in that shape, so only a document using a weighted set or a sentence is one an older
//! build cannot read.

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

/// What happens to a crew whose account reaches its usage limit (#5046). Flotilla decides; the
/// proxy never switches accounts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AtLimit {
    /// The crew stops, and a person is told the reset, the usable accounts and the one action
    /// that moves it.
    #[default]
    Ask,
    /// Flotilla draws another usable account and rebinds the crew, recording why; with none
    /// usable it asks.
    Move,
}

impl AtLimit {
    pub fn is_ask(&self) -> bool {
        *self == Self::Ask
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Move => "move",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "ask" => Ok(Self::Ask),
            "move" => Ok(Self::Move),
            other => Err(format!("at_limit `{other}` is not one of ask, move")),
        }
    }
}

/// How one harness names one model family it runs (#5044): a single name, as every document of
/// the #4783 shape holds, or a weighted set of the harness's names, aliases or exact versions,
/// one of which a draw picks once the harness is drawn. An empty name runs the harness's default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FamilyNames {
    /// The one name the harness runs the family as.
    One(String),
    /// Names by weight; a name of weight 0 is never drawn.
    Weighted(BTreeMap<String, Weight>),
}

impl FamilyNames {
    /// Each name with its weight: a single name weighs 1.
    pub fn weighted(&self) -> Vec<(&str, f64)> {
        match self {
            Self::One(name) => vec![(name.as_str(), 1.0)],
            Self::Weighted(names) => names.iter().map(|(name, weight)| (name.as_str(), weight.0)).collect(),
        }
    }

    /// Whether any name can be drawn.
    pub fn runnable(&self) -> bool {
        self.weighted().iter().any(|(_, weight)| *weight > 0.0)
    }

    /// The heaviest name, ties to the first; none when every name weighs 0.
    pub fn likeliest(&self) -> Option<&str> {
        heaviest(self.weighted().into_iter())
    }

    /// Sets `name` to `weight` in the family's set; a single name joins the set at weight 1.
    pub fn weigh(&mut self, name: &str, weight: Weight) {
        if let Self::One(held) = self {
            *self = Self::Weighted(BTreeMap::from([(std::mem::take(held), Weight(1.0))]));
        }
        if let Self::Weighted(names) = self {
            names.insert(name.to_owned(), weight);
        }
    }

    /// The family less `name`; none when no name is left.
    pub fn without(&self, name: &str) -> Option<Self> {
        match self {
            Self::One(held) if held == name => None,
            Self::One(_) => Some(self.clone()),
            Self::Weighted(names) => {
                let left: BTreeMap<String, Weight> = names.iter().filter(|(held, _)| *held != name).map(|(k, v)| (k.clone(), *v)).collect();
                (!left.is_empty()).then_some(Self::Weighted(left))
            }
        }
    }
}

impl From<&str> for FamilyNames {
    fn from(name: &str) -> Self {
        Self::One(name.to_owned())
    }
}

/// One harness's row: its weight among the harnesses that run the drawn family, and each family it
/// runs, with the name or weighted names it runs it as.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessWeights {
    pub weight: Weight,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, FamilyNames>,
}

impl HarnessWeights {
    /// The names this harness runs `family` as, when it runs it at all: a family whose every name
    /// weighs 0 it does not run.
    pub fn runs(&self, family: &str) -> Option<&FamilyNames> {
        self.models.get(family).filter(|names| names.runnable())
    }
}

/// One feature's row (#5044): the sentence saying when a task carries it, and its multipliers
/// over model families. Read from bare multipliers too, the #4783 shape, and written so while it
/// has no sentence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureRow {
    /// When the feature applies, in a sentence a dispatcher or an agent reads to decide whether a
    /// task carries it.
    pub applies_when: Option<String>,
    /// Family → multiplier.
    pub multipliers: BTreeMap<String, Weight>,
}

impl FeatureRow {
    /// A row of `multipliers` with no sentence.
    pub fn of(multipliers: BTreeMap<String, Weight>) -> Self {
        Self { applies_when: None, multipliers }
    }
}

/// [`FeatureRow`]'s two written shapes.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum FeatureRowShape {
    Described {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        applies_when: Option<String>,
        multipliers: BTreeMap<String, Weight>,
    },
    Bare(BTreeMap<String, Weight>),
}

impl Serialize for FeatureRow {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.applies_when {
            None => FeatureRowShape::Bare(self.multipliers.clone()),
            Some(sentence) => FeatureRowShape::Described { applies_when: Some(sentence.clone()), multipliers: self.multipliers.clone() },
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FeatureRow {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match FeatureRowShape::deserialize(deserializer)? {
            FeatureRowShape::Described { applies_when, multipliers } => Self { applies_when, multipliers },
            FeatureRowShape::Bare(multipliers) => Self::of(multipliers),
        })
    }
}

/// The whole weights document (#4783).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchWeightsSpec {
    /// Base rows: role capability → model family → absolute weight.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, BTreeMap<String, Weight>>,
    /// Feature rows: feature name → when it applies, and family → multiplier.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub features: BTreeMap<String, FeatureRow>,
    /// Harness name → its weight and the families it runs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harnesses: BTreeMap<String, HarnessWeights>,
    #[serde(default)]
    pub surface_default: DispatchSurface,
    /// The percentage of any usage window an account keeps in reserve (#5046): one with less left
    /// in any window takes no new crews, so running crews are not all cut off together, and counts
    /// as unusable for the model draw. Absent keeps no reserve. Written only when set, so a
    /// document without it reads and writes back as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve_percent: Option<Weight>,
    /// What happens to a crew whose account reaches its usage limit (#5046). Written only when it
    /// is not the default `ask`.
    #[serde(default, skip_serializing_if = "AtLimit::is_ask")]
    pub at_limit: AtLimit,
}

impl DispatchWeightsSpec {
    /// The weights admission draws by when the fleet has no DispatchWeights record (#1927's durable
    /// default per role, absorbed by #4783): the choices the retired seeded capability table made,
    /// each the only one its row allows. A spelling left empty runs the harness's default model.
    pub fn builtin() -> Self {
        let row = |model: &str| BTreeMap::from([(model.to_owned(), Weight(1.0))]);
        let harness = |models: &[(&str, &str)]| HarnessWeights {
            weight: Weight(1.0),
            models: models.iter().map(|(model, spelling)| ((*model).to_owned(), FamilyNames::from(*spelling))).collect(),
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
            reserve_percent: None,
            at_limit: AtLimit::Ask,
        }
    }

    /// The base row of role capability `capability`, under its own name or the one it is an alias
    /// of (`coding` is `code`, `code-review` is `review`).
    pub fn base_row(&self, capability: &str) -> Option<(&str, &BTreeMap<String, Weight>)> {
        let canonical = canonical_capability(capability);
        self.models.get_key_value(capability).or_else(|| self.models.get_key_value(canonical)).map(|(name, row)| (name.as_str(), row))
    }

    /// The likeliest choice for `capability`: its heaviest family, the heaviest harness that runs
    /// it and that harness's heaviest name for it, ties to the first by name, as
    /// `(harness, name)`, an empty name being the harness's default. None for a capability with no
    /// row or no runnable family.
    pub fn likeliest(&self, capability: &str) -> Option<(&str, &str)> {
        let (_, row) = self.base_row(capability)?;
        let family = heaviest(
            row.iter()
                .filter(|(family, _)| self.harnesses.values().any(|harness| harness.runs(family).is_some()))
                .map(|(family, weight)| (family.as_str(), weight.0)),
        )?;
        let harness = heaviest(
            self.harnesses
                .iter()
                .filter(|(_, harness)| harness.runs(family).is_some())
                .map(|(name, harness)| (name.as_str(), harness.weight.0)),
        )?;
        Some((harness, self.harnesses[harness].runs(family)?.likeliest()?))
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
        let features = self.features.iter().map(|(row, feature)| (row.clone(), feature.multipliers.clone())).collect();
        for (table, rows) in [("models", &self.models), ("features", &features)] {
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
            for (family, names) in &harness.models {
                if family.trim().is_empty() {
                    return Err(format!("harnesses.{name}: a model id must be nonempty"));
                }
                if let FamilyNames::Weighted(names) = names {
                    if names.is_empty() {
                        return Err(format!("harnesses.{name}.{family}: a weighted family names at least one version"));
                    }
                    for (version, weight) in names {
                        check(format!("harnesses.{name}.{family}.{version}"), weight)?;
                    }
                }
            }
        }
        if let Some(reserve) = self.reserve_percent {
            if !(reserve.0.is_finite() && (0.0..=100.0).contains(&reserve.0)) {
                return Err(format!("reserve_percent: {} must be a percentage from 0 to 100", reserve.0));
            }
        }
        for (row, feature) in &self.features {
            if feature.applies_when.as_deref().is_some_and(|sentence| sentence.trim().is_empty()) {
                return Err(format!("features.{row}: the sentence saying when it applies must be nonempty when given"));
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

#[cfg(test)]
mod tests {
    use super::*;

    // Compatibility (#5044): a document in the #4783 shape (each family one name, each feature row
    // bare multipliers) reads, and writes back exactly as it was, so a build that knows only that
    // shape still reads what this one writes for it.
    #[test]
    fn a_document_in_the_4783_shape_reads_and_writes_back_unchanged() {
        let document = serde_json::json!({
            "models": {"code": {"codex-default": 1.0, "claude-opus": 3.0}},
            "features": {"ui": {"codex-default": 0.0}},
            "harnesses": {
                "codex": {"weight": 1.0, "models": {"codex-default": ""}},
                "claude-code": {"weight": 1.0, "models": {"claude-opus": "opus"}},
            },
            "surface_default": "cli",
        });
        let spec: DispatchWeightsSpec = serde_json::from_value(document.clone()).expect("today's shape reads");
        assert_eq!(spec.harnesses["claude-code"].models["claude-opus"], FamilyNames::One("opus".into()));
        assert_eq!(spec.features["ui"], FeatureRow::of(BTreeMap::from([("codex-default".into(), Weight(0.0))])));
        assert_eq!(serde_json::to_value(&spec).expect("write"), document);
        assert_eq!(spec.likeliest("code"), Some(("claude-code", "opus")));
    }

    // Behaviour (#5044): a family may be a weighted set of a harness's names, and a feature row may
    // carry the sentence saying when it applies; both read and write back, and the likeliest choice
    // takes the heaviest name.
    #[test]
    fn weighted_versions_and_a_feature_sentence_read_and_write_back() {
        let document = serde_json::json!({
            "models": {"review": {"claude-opus": 1.0}},
            "features": {"wire": {"applies_when": "The task changes bytes another build reads.", "multipliers": {"claude-opus": 2.0}}},
            "harnesses": {"claude-code": {"weight": 1.0, "models": {"claude-opus": {"opus": 9.0, "claude-opus-5-5": 1.0}}}},
            "surface_default": "cli",
        });
        let spec: DispatchWeightsSpec = serde_json::from_value(document.clone()).expect("reads");
        spec.validate().expect("valid");
        assert_eq!(spec.features["wire"].applies_when.as_deref(), Some("The task changes bytes another build reads."));
        assert_eq!(serde_json::to_value(&spec).expect("write"), document);
        assert_eq!(spec.likeliest("review"), Some(("claude-code", "opus")));

        let mut negative = spec.clone();
        negative
            .harnesses
            .get_mut("claude-code")
            .expect("harness")
            .models
            .get_mut("claude-opus")
            .expect("family")
            .weigh("opus", Weight(-1.0));
        assert!(negative.validate().expect_err("refused").contains("harnesses.claude-code.claude-opus.opus"));
    }

    // Behaviour (#5046): the reserve and the at-limit setting read and write back beside the
    // weights; a document without them reads as no reserve and `ask`, and writes neither back
    // (the #4783 test above), and a reserve outside 0..=100 is refused.
    #[test]
    fn the_reserve_and_the_at_limit_setting_read_and_write_back() {
        let document = serde_json::json!({
            "models": {"code": {"claude-opus": 1.0}},
            "surface_default": "cli",
            "reserve_percent": 10.0,
            "at_limit": "move",
        });
        let spec: DispatchWeightsSpec = serde_json::from_value(document.clone()).expect("reads");
        spec.validate().expect("valid");
        assert_eq!((spec.reserve_percent, spec.at_limit), (Some(Weight(10.0)), AtLimit::Move));
        assert_eq!(serde_json::to_value(&spec).expect("write"), document);

        let older: DispatchWeightsSpec = serde_json::from_value(serde_json::json!({"surface_default": "cli"})).expect("older reads");
        assert_eq!((older.reserve_percent, older.at_limit), (None, AtLimit::Ask));
        assert_eq!(DispatchWeightsSpec::builtin().at_limit, AtLimit::Ask, "move ships off");

        for refused in [-1.0, 100.5, f64::NAN] {
            let spec = DispatchWeightsSpec { reserve_percent: Some(Weight(refused)), ..spec.clone() };
            assert!(spec.validate().expect_err("refused").contains("reserve_percent"), "{refused}");
        }
    }
}
