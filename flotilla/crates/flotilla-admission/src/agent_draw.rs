//! The weighted draw of a role's model and harness at admission (#4783).
//!
//! 1. Drop the harnesses that can't run in the surface (or that a pin excludes).
//! 2. Drop the models no harness left runs.
//! 3. Draw the model from base × multipliers, normalised.
//! 4. Draw a harness among those that run it, by weight.
//!
//! The draw is pure over the weights, the role's pins, the harnesses' shapes and a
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
    /// The harness-neutral model id drawn.
    pub model: String,
    /// The harness's spelling of the model; none runs the harness's default.
    pub spelling: Option<String>,
    /// The shape the harness runs in; none for a harness that declares no shapes.
    pub shape: Option<String>,
    /// The probability the model was drawn with.
    pub model_p: f64,
    /// The probability the harness was drawn with, given the model.
    pub harness_p: f64,
}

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
    pub dropped_harnesses: Vec<Dropped>,
    pub dropped_models: Vec<Dropped>,
    /// The normalised model distribution drawn from.
    pub models: BTreeMap<String, f64>,
    /// The normalised harness distribution for the drawn model.
    pub harnesses: BTreeMap<String, f64>,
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
fn pick(weights: &[f64], random: &dyn RandomSource) -> usize {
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

/// Draws `capability`'s model and harness from `weights`. `Err` names why nothing can be drawn;
/// the working says what was dropped on the way there.
pub fn draw(
    weights: &DispatchWeightsSpec,
    capability: &str,
    features: &[String],
    surface: DispatchSurface,
    pins: &Pins,
    shapes_of: ShapesOf<'_>,
    random: &dyn RandomSource,
) -> (Working, Result<Drawn, String>) {
    let mut working = Working {
        capability: capability.to_owned(),
        surface: surface.as_str(),
        features: features.to_vec(),
        base: BTreeMap::new(),
        multipliers: BTreeMap::new(),
        dropped_harnesses: Vec::new(),
        dropped_models: Vec::new(),
        models: BTreeMap::new(),
        harnesses: BTreeMap::new(),
        drawn: None,
    };
    let Some((_, base)) = weights.base_row(capability) else {
        let canonical = canonical_capability(capability);
        return (working, Err(format!("the dispatch weights have no `{canonical}` row")));
    };
    working.base = base.iter().map(|(model, weight)| (model.clone(), weight.0)).collect();

    // 1. Harnesses that can run here, with the shapes each keeps.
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
        harnesses.insert(name, (harness.weight.0, shapes));
    }

    // 2 and 3. Each model's weight, base × multipliers, kept while a harness left runs it.
    let mut models: Vec<(&str, f64)> = Vec::new();
    for (model, base_weight) in base {
        let multipliers: BTreeMap<String, f64> = features
            .iter()
            .filter_map(|feature| weights.features.get(feature)?.get(model).map(|multiplier| (feature.clone(), multiplier.0)))
            .collect();
        let weight = multipliers.values().fold(base_weight.0, |weight, multiplier| weight * multiplier);
        if !multipliers.is_empty() {
            working.multipliers.insert(model.clone(), multipliers.clone());
        }
        let drop = |reason: String| Dropped { name: model.clone(), reason };
        let runs = |name: &str| weights.harnesses.get(name).and_then(|harness| harness.models.get(model));
        if let Some(pinned) = &pins.model {
            let spelled = harnesses.keys().any(|name| runs(name).is_some_and(|spelling| spelling == pinned));
            if pinned != model && !spelled {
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
        if !harnesses.keys().any(|name| runs(name).is_some()) {
            working.dropped_models.push(drop(format!("no harness left runs it in the {} surface", surface.as_str())));
            continue;
        }
        models.push((model, weight));
    }
    if models.is_empty() {
        return (working, Err(format!("no model is left to draw for `{capability}`")));
    }
    let total: f64 = models.iter().map(|(_, weight)| weight).sum();
    working.models = models.iter().map(|(model, weight)| ((*model).to_owned(), weight / total)).collect();
    let model = models[pick(&models.iter().map(|(_, weight)| *weight).collect::<Vec<_>>(), random)].0;

    // 4. A harness that runs the model, by weight. A model pinned by a harness's spelling keeps
    // only the harnesses that spell it so.
    let spells = |spelling: &String| pins.model.as_deref().is_none_or(|pinned| pinned == model || pinned == spelling);
    let running: Vec<(&str, f64, &Vec<String>)> = harnesses
        .iter()
        .filter(|(name, _)| weights.harnesses.get(**name).and_then(|harness| harness.models.get(model)).is_some_and(spells))
        .map(|(name, (weight, shapes))| (*name, *weight, shapes))
        .collect();
    let harness_total: f64 = running.iter().map(|(_, weight, _)| weight).sum();
    working.harnesses = running.iter().map(|(name, weight, _)| ((*name).to_owned(), weight / harness_total)).collect();
    let (harness, harness_weight, shapes) = running[pick(&running.iter().map(|(_, weight, _)| *weight).collect::<Vec<_>>(), random)];
    let spelling = weights.harnesses[harness].models[model].clone();
    let drawn = Drawn {
        harness: harness.to_owned(),
        model: model.to_owned(),
        spelling: (!spelling.is_empty()).then_some(spelling),
        // The harness's own default when it runs here, else the first shape it keeps.
        shape: shapes_of(harness).into_iter().find(|shape| shapes.contains(shape)),
        model_p: working.models[model],
        harness_p: harness_weight / harness_total,
    };
    working.drawn = Some(drawn.clone());
    (working, Ok(drawn))
}
