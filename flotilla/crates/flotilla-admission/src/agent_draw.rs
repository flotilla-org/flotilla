//! The weighted draw of a role's model family, harness and version at admission (#4783, #5044).
//!
//! 1. Drop the harnesses that can't run in the surface, that a pin excludes, or that no account
//!    usable for this start can run (a harness that declares no account access needs none).
//! 2. Drop the families no harness left runs.
//! 3. Draw the family from base × multipliers, normalised.
//! 4. Draw a harness among those that run it, by weight.
//! 5. Draw the version: one of the harness's names for the family, by weight.
//!
//! The account itself is drawn later, among the usable accounts the placed host holds. The draw is
//! pure over the weights, the role's pins, the harnesses' shapes, the role's usable accounts and a
//! [`RandomSource`]; its working is returned whole so admission can log it as a span.

use std::collections::BTreeMap;

use flotilla_agent_connector::TUI_SHAPE;
use flotilla_resources::{dispatch_weights::canonical_capability, DispatchSurface, DispatchWeightsSpec};
use serde::Serialize;

use crate::random::RandomSource;

/// What a role's configuration already fixes: each is a pin the draw keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pins {
    pub harness: Option<String>,
    /// A neutral model id, or a harness's spelling of one.
    pub model: Option<String>,
    pub shape: Option<String>,
}

/// One drawn choice.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Drawn {
    pub harness: String,
    /// The model family drawn.
    pub model: String,
    /// The harness's name for the family that was drawn, a name, alias or exact version; none
    /// runs the harness's default.
    pub spelling: Option<String>,
    /// The shape the harness runs in; none for a harness that declares no shapes.
    pub shape: Option<String>,
    /// The probability the family was drawn with.
    pub model_p: f64,
    /// The probability the harness was drawn with, given the family.
    pub harness_p: f64,
    /// The probability the name was drawn with, given the family and the harness.
    pub version_p: f64,
}

/// The accounts one role could use on one harness for this start (#5044): those granted to the
/// project for the harness's account access, less any at a reported usage limit (#4906).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AccountsFor {
    /// The access the harness's account must supply, such as `claude:subscription`.
    pub access: String,
    /// The usable credentials, sorted.
    pub usable: Vec<String>,
    /// Each granted credential that is not usable, with why.
    pub unusable: BTreeMap<String, String>,
    /// When the first unusable credential at a limit resets (RFC 3339, UTC).
    pub earliest_reset: Option<String>,
    /// Why the harness has no usable account beyond the credentials: no grant authorizes any, or
    /// the role's account pin is not one it can use.
    pub refusal: Option<String>,
    /// Each credential's pace and the readings it was judged from, their age and source (#5046);
    /// a credential with no reading is on pace and absent here.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub paces: BTreeMap<String, crate::account_pace::AccountPace>,
    /// Why readings beyond this host's own could not be read, when they could not: the draw went
    /// ahead as if those accounts had no reading.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readings_unavailable: Option<String>,
}

impl AccountsFor {
    /// Why the harness is dropped for want of an account; none while one is usable.
    fn drop_reason(&self) -> Option<String> {
        if !self.usable.is_empty() {
            return None;
        }
        if let Some(refusal) = &self.refusal {
            return Some(refusal.clone());
        }
        if self.unusable.is_empty() {
            return Some(format!("no CredentialGrant authorizes an account that supplies `{}`", self.access));
        }
        let reasons: Vec<String> = self.unusable.iter().map(|(credential, reason)| format!("`{credential}`: {reason}")).collect();
        Some(format!("no usable account for `{}`: {}", self.access, reasons.join("; ")))
    }
}

/// The accounts the role could use on each harness that declares account access; a harness absent
/// from it declares none, and is never dropped for want of an account.
pub type AccountsOf<'a> = &'a BTreeMap<String, AccountsFor>;

/// Why a harness or model was dropped before the draw.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dropped {
    pub name: String,
    pub reason: String,
}

/// The draw's working, logged on the `dispatch.draw` span.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Working {
    pub capability: String,
    pub surface: &'static str,
    pub features: Vec<String>,
    pub base: BTreeMap<String, f64>,
    /// Per model, the multiplier each feature with a cell for it applied.
    pub multipliers: BTreeMap<String, BTreeMap<String, f64>>,
    /// The sentence each applied feature's row gives for when it applies.
    pub feature_sentences: BTreeMap<String, String>,
    /// Per harness that declares account access, the accounts usable for this start and why each
    /// other is not, with the earliest reset.
    pub accounts: BTreeMap<String, AccountsFor>,
    pub dropped_harnesses: Vec<Dropped>,
    pub dropped_models: Vec<Dropped>,
    /// The normalised family distribution drawn from.
    pub models: BTreeMap<String, f64>,
    /// The normalised harness distribution for the drawn family.
    pub harnesses: BTreeMap<String, f64>,
    /// The normalised distribution over the drawn harness's names for the drawn family.
    pub versions: BTreeMap<String, f64>,
    pub drawn: Option<Drawn>,
}

/// The shapes `harness` declares, its default first; empty when it declares none.
pub type ShapesOf<'a> = &'a dyn Fn(&str) -> Vec<String>;

/// The shapes `harness` can run in on `surface`. A harness that declares none runs in a terminal.
fn shapes_on(shapes: &[String], surface: DispatchSurface) -> Option<Vec<String>> {
    if shapes.is_empty() {
        return (surface != DispatchSurface::AgentView).then(Vec::new);
    }
    let kept: Vec<String> = shapes
        .iter()
        .filter(|shape| match surface {
            DispatchSurface::Cli => *shape == TUI_SHAPE,
            DispatchSurface::AgentView => *shape != TUI_SHAPE,
            DispatchSurface::Any => true,
        })
        .cloned()
        .collect();
    (!kept.is_empty()).then_some(kept)
}

/// Draws one index of `weights` with probability proportional to its weight. `weights` sum to
/// more than zero.
pub(crate) fn pick(weights: &[f64], random: &dyn RandomSource) -> usize {
    const RESOLUTION: u32 = 1 << 24;
    let total: f64 = weights.iter().sum();
    let target = f64::from(random.below(RESOLUTION)) / f64::from(RESOLUTION) * total;
    let mut cumulative = 0.0;
    for (index, weight) in weights.iter().enumerate() {
        cumulative += weight;
        if *weight > 0.0 && target < cumulative {
            return index;
        }
    }
    weights.iter().rposition(|weight| *weight > 0.0).unwrap_or(0)
}

/// Draws `capability`'s family, harness and version from `weights`. `Err` names why nothing can
/// be drawn, with each reason a harness or family was dropped and the earliest account reset; the
/// working says the same.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    weights: &DispatchWeightsSpec,
    capability: &str,
    features: &[String],
    surface: DispatchSurface,
    pins: &Pins,
    shapes_of: ShapesOf<'_>,
    accounts: AccountsOf<'_>,
    random: &dyn RandomSource,
) -> (Working, Result<Drawn, String>) {
    let mut working = Working {
        capability: capability.to_owned(),
        surface: surface.as_str(),
        features: features.to_vec(),
        base: BTreeMap::new(),
        multipliers: BTreeMap::new(),
        feature_sentences: features
            .iter()
            .filter_map(|feature| Some((feature.clone(), weights.features.get(feature)?.applies_when.clone()?)))
            .collect(),
        accounts: accounts
            .iter()
            .filter(|(harness, _)| weights.harnesses.contains_key(*harness))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        dropped_harnesses: Vec::new(),
        dropped_models: Vec::new(),
        models: BTreeMap::new(),
        harnesses: BTreeMap::new(),
        versions: BTreeMap::new(),
        drawn: None,
    };
    let Some((_, base)) = weights.base_row(capability) else {
        let canonical = canonical_capability(capability);
        return (working, Err(format!("the dispatch weights have no `{canonical}` row")));
    };
    working.base = base.iter().map(|(model, weight)| (model.clone(), weight.0)).collect();

    // 1. Harnesses that can run here, with the shapes each keeps, and an account usable for them.
    let mut harnesses: BTreeMap<&str, (f64, Vec<String>)> = BTreeMap::new();
    for (name, harness) in &weights.harnesses {
        let drop = |reason: String| Dropped { name: name.clone(), reason };
        if pins.harness.as_deref().is_some_and(|pinned| pinned != name) {
            working.dropped_harnesses.push(drop("the role pins another harness".into()));
            continue;
        }
        if harness.weight.0 <= 0.0 {
            working.dropped_harnesses.push(drop("weight 0".into()));
            continue;
        }
        let Some(mut shapes) = shapes_on(&shapes_of(name), surface) else {
            working.dropped_harnesses.push(drop(format!("no shape it declares runs in the {} surface", surface.as_str())));
            continue;
        };
        if let Some(pinned) = &pins.shape {
            if !shapes.contains(pinned) {
                working.dropped_harnesses.push(drop(format!("it has no `{pinned}` shape in the {} surface", surface.as_str())));
                continue;
            }
            shapes = vec![pinned.clone()];
        }
        if let Some(reason) = accounts.get(name).and_then(AccountsFor::drop_reason) {
            working.dropped_harnesses.push(drop(reason));
            continue;
        }
        harnesses.insert(name, (harness.weight.0, shapes));
    }

    // The names a harness left runs `family` as that the role's model pin allows: all of them
    // when the pin is the family itself or there is none, else the pinned name alone.
    let offered = |harness: &str, family: &str| -> Vec<(String, f64)> {
        let Some(names) = weights.harnesses.get(harness).and_then(|harness| harness.runs(family)) else { return Vec::new() };
        let names = names.weighted().into_iter().filter(|(_, weight)| *weight > 0.0);
        match pins.model.as_deref() {
            Some(pinned) if pinned != family => names.filter(|(name, _)| *name == pinned).map(|(n, w)| (n.to_owned(), w)).collect(),
            _ => names.map(|(n, w)| (n.to_owned(), w)).collect(),
        }
    };

    // 2 and 3. Each family's weight, base × multipliers, kept while a harness left runs it.
    let mut models: Vec<(&str, f64)> = Vec::new();
    for (model, base_weight) in base {
        let multipliers: BTreeMap<String, f64> = features
            .iter()
            .filter_map(|feature| weights.features.get(feature)?.multipliers.get(model).map(|multiplier| (feature.clone(), multiplier.0)))
            .collect();
        let weight = multipliers.values().fold(base_weight.0, |weight, multiplier| weight * multiplier);
        if !multipliers.is_empty() {
            working.multipliers.insert(model.clone(), multipliers.clone());
        }
        let drop = |reason: String| Dropped { name: model.clone(), reason };
        if let Some(pinned) = &pins.model {
            let named = harnesses.keys().any(|name| !offered(name, model).is_empty());
            if pinned != model && !named {
                working.dropped_models.push(drop("the role pins another model".into()));
                continue;
            }
        }
        if base_weight.0 <= 0.0 {
            working.dropped_models.push(drop("base weight 0".into()));
            continue;
        }
        if let Some((feature, _)) = multipliers.iter().find(|(_, multiplier)| **multiplier <= 0.0) {
            working.dropped_models.push(drop(format!("feature `{feature}` multiplies it by 0")));
            continue;
        }
        if !harnesses.keys().any(|name| !offered(name, model).is_empty()) {
            let why = match weights.harnesses.values().any(|harness| harness.runs(model).is_some()) {
                true => format!("no harness left runs it in the {} surface", surface.as_str()),
                false => "no harness runs any version of it".to_owned(),
            };
            working.dropped_models.push(drop(why));
            continue;
        }
        models.push((model, weight));
    }
    if models.is_empty() {
        let refusal = nothing_left(capability, &working);
        return (working, Err(refusal));
    }
    let total: f64 = models.iter().map(|(_, weight)| weight).sum();
    working.models = models.iter().map(|(model, weight)| ((*model).to_owned(), weight / total)).collect();
    let model = models[pick(&models.iter().map(|(_, weight)| *weight).collect::<Vec<_>>(), random)].0;

    // 4. A harness that runs the family, by weight.
    let running: Vec<(&str, f64, &Vec<String>)> = harnesses
        .iter()
        .filter(|(name, _)| !offered(name, model).is_empty())
        .map(|(name, (weight, shapes))| (*name, *weight, shapes))
        .collect();
    let harness_total: f64 = running.iter().map(|(_, weight, _)| weight).sum();
    working.harnesses = running.iter().map(|(name, weight, _)| ((*name).to_owned(), weight / harness_total)).collect();
    let (harness, harness_weight, shapes) = running[pick(&running.iter().map(|(_, weight, _)| *weight).collect::<Vec<_>>(), random)];

    // 5. The version: one of the harness's names for the family, by weight. A family with one
    // name draws nothing, so a document of the #4783 shape draws exactly as it did.
    let names = offered(harness, model);
    let version_total: f64 = names.iter().map(|(_, weight)| weight).sum();
    working.versions = names.iter().map(|(name, weight)| (name.clone(), weight / version_total)).collect();
    let chosen = match names.len() {
        1 => 0,
        _ => pick(&names.iter().map(|(_, weight)| *weight).collect::<Vec<_>>(), random),
    };
    let (spelling, version_weight) = names[chosen].clone();
    let drawn = Drawn {
        harness: harness.to_owned(),
        model: model.to_owned(),
        spelling: (!spelling.is_empty()).then_some(spelling),
        // The harness's own default when it runs here, else the first shape it keeps.
        shape: shapes_of(harness).into_iter().find(|shape| shapes.contains(shape)),
        model_p: working.models[model],
        harness_p: harness_weight / harness_total,
        version_p: version_weight / version_total,
    };
    working.drawn = Some(drawn.clone());
    (working, Ok(drawn))
}

/// The refusal of a draw with no family left: each harness and family dropped, with why, and the
/// earliest reset of an account at its limit.
fn nothing_left(capability: &str, working: &Working) -> String {
    let mut refusal = format!("no model is left to draw for `{capability}`");
    let reasons: Vec<String> = working
        .dropped_harnesses
        .iter()
        .map(|dropped| format!("harness `{}`: {}", dropped.name, dropped.reason))
        .chain(working.dropped_models.iter().map(|dropped| format!("model `{}`: {}", dropped.name, dropped.reason)))
        .collect();
    if !reasons.is_empty() {
        refusal.push_str(&format!(" ({})", reasons.join("; ")));
    }
    let dropped: Vec<&str> = working.dropped_harnesses.iter().map(|dropped| dropped.name.as_str()).collect();
    let earliest = working
        .accounts
        .iter()
        .filter(|(harness, _)| dropped.contains(&harness.as_str()))
        .filter_map(|(_, accounts)| accounts.earliest_reset.as_deref())
        .min();
    if let Some(earliest) = earliest {
        refusal.push_str(&format!("; the earliest account reset is {earliest}"));
    }
    refusal
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// A random source that answers `answers` in turn and counts what it was asked.
    struct Scripted {
        answers: Mutex<Vec<u32>>,
        asked: Mutex<u32>,
    }

    impl RandomSource for Scripted {
        fn below(&self, bound: u32) -> u32 {
            *self.asked.lock().unwrap() += 1;
            self.answers.lock().unwrap().pop().unwrap_or(0) % bound
        }

        fn seed(&self) -> u64 {
            0
        }
    }

    // Compatibility (#5044): with each family one name, as every #4783 document has, the draw asks
    // the random source exactly what it asked before, once for the family and once for the harness,
    // so a seeded start draws its agent and then its account as it did.
    #[test]
    fn a_document_of_single_names_asks_for_the_family_and_harness_only() {
        let weights = DispatchWeightsSpec::builtin();
        let shapes = |_: &str| vec![TUI_SHAPE.to_owned()];
        for capability in ["code", "review", "governor"] {
            let random = Scripted { answers: Mutex::new(vec![7, 3]), asked: Mutex::new(0) };
            let (_, drawn) = draw(&weights, capability, &[], DispatchSurface::Cli, &Pins::default(), &shapes, &BTreeMap::new(), &random);
            let drawn = drawn.expect("drawn");
            assert_eq!((*random.asked.lock().unwrap(), drawn.version_p), (2, 1.0), "{capability}");
        }
    }
}
