//! The fleet's dispatch weights edited through binnacle's general table and verb surface (#4783):
//! the `fleet` subject is the fleet's DispatchWeights record (see `flotilla_store::register_subjects`),
//! and each verb here rewrites one cell of it, presented by `verbs/fleet.yaml`. Every weight shape
//! is provisional; the verbs edit whatever the record holds, including a family's weighted
//! versions and the sentence saying when a feature applies (#5044).
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_resources::{
    DispatchSurface, DispatchWeights, DispatchWeightsSpec, FamilyNames, HarnessWeights, InputMeta, ResourceError, Weight,
};
use flotilla_store::kind_ports::KindKeyed;
use flotilla_verbs::{Call, Duplicate, Failure, NativeVerb, Verb, VerbRegistry};
use serde_json::Value;

flotilla_verbs::baked!();

/// Registers the weights verbs, each writing through `weights`, with their presentation.
pub fn register_verbs(registry: &mut VerbRegistry, weights: Arc<dyn KindKeyed<DispatchWeights>>) -> Result<(), Duplicate> {
    registry.register(Weigh { weights: Arc::clone(&weights) })?;
    registry.register(Spell { weights: Arc::clone(&weights) })?;
    registry.register(Drop { weights: Arc::clone(&weights) })?;
    registry.register(Surface { weights })?;
    registry.present(flotilla_verbs::presentations(VERBS))
}

/// Sets one weight: a capability's base weight for a model family (`models`), a feature's
/// multiplier for a family (`features`), or a harness's own weight (`harnesses`, no model). A
/// feature row also takes the sentence saying when the feature applies, with or without a
/// multiplier; a feature not yet named is added. Setting what it already holds changes nothing.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "fleet.weigh", subject = "fleet", effect = "write", idempotent)]
pub(crate) struct WeighParams {
    /// `models`, `features` or `harnesses`.
    #[param(options("models", "features", "harnesses"))]
    table: String,
    /// The capability, the feature or the harness.
    row: String,
    /// The model family; none for a harness's own weight or a feature's sentence alone.
    model: Option<String>,
    /// A finite number of at least 0. 0 excludes the family (or the harness). Required except
    /// for a feature's sentence alone.
    weight: Option<f64>,
    /// For a feature: when a task carries it, in one sentence.
    applies_when: Option<String>,
}

/// Sets how a harness names a model family it runs, adding the family to those it runs; an empty
/// name runs the harness's default. Without a weight the family is that one name; with one, the
/// name joins the family's weighted versions at that weight, a family's single name joining at
/// weight 1. A harness not yet named is added at weight 1.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "fleet.spell", subject = "fleet", effect = "write", idempotent)]
struct SpellParams {
    harness: String,
    model: String,
    spelling: Option<String>,
    /// The name's weight among the family's versions: a finite number of at least 0.
    weight: Option<f64>,
}

/// Removes one cell, or a whole row when no model is given. With a spelling, removes only that
/// version of a harness's family, the family going with its last version.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "fleet.drop", subject = "fleet", effect = "destructive", idempotent)]
struct DropParams {
    #[param(options("models", "features", "harnesses"))]
    table: String,
    row: String,
    model: Option<String>,
    /// One version of the harness's family `model`.
    spelling: Option<String>,
}

/// Sets the surface a convoy started without `--surface` runs in.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "fleet.surface", subject = "fleet", effect = "write", idempotent)]
struct SurfaceParams {
    #[param(options("cli", "agent-view", "any"))]
    surface: String,
}

pub(crate) struct Weigh {
    pub(crate) weights: Arc<dyn KindKeyed<DispatchWeights>>,
}

struct Spell {
    weights: Arc<dyn KindKeyed<DispatchWeights>>,
}

struct Drop {
    weights: Arc<dyn KindKeyed<DispatchWeights>>,
}

struct Surface {
    weights: Arc<dyn KindKeyed<DispatchWeights>>,
}

/// One edit of a weights document; `Err` refuses it, with why.
type Edit<'a> = &'a (dyn Fn(&mut DispatchWeightsSpec) -> Result<(), String> + Sync);

/// Applies `edit` to the subject's weights record and writes it while it is still the version
/// read; a refused edit, or a document the edit leaves invalid, writes nothing.
async fn rewrite(weights: &dyn KindKeyed<DispatchWeights>, call: &Call<'_>, edit: Edit<'_>) -> Result<Option<Value>, Failure> {
    let [subject] = call.subjects else { return Err(Failure::Failed("a weights verb edits one weights record at a time".into())) };
    let name = subject.row.get("metadata.name").and_then(Value::as_str).ok_or("the weights row has no name")?;
    let namespace = subject.row.get("metadata.namespace").and_then(Value::as_str).ok_or("the weights row has no namespace")?;
    let current = weights.get(namespace, name).await.map_err(|error| Failure::Failed(error.to_string()))?;
    let mut spec = current.spec.clone();
    edit(&mut spec).map_err(Failure::Refused)?;
    spec.validate().map_err(Failure::Refused)?;
    if spec == current.spec {
        return Ok(None);
    }
    let meta = InputMeta::builder().name(name.to_owned()).build();
    match weights.update(namespace, &meta, &current.metadata.resource_version, spec).await {
        Ok(_) => Ok(None),
        Err(conflict @ ResourceError::Conflict { .. }) => {
            Err(Failure::Failed(format!("{conflict}; the weights changed meanwhile, run it again")))
        }
        Err(error) => Err(Failure::Failed(error.to_string())),
    }
}

/// The weights at `table`'s `row`, `model`: a base weight or a multiplier.
fn cell<'a>(
    spec: &'a mut DispatchWeightsSpec,
    table: &str,
    row: &str,
) -> Result<&'a mut std::collections::BTreeMap<String, Weight>, String> {
    match table {
        "models" => Ok(spec.models.entry(row.to_owned()).or_default()),
        "features" => Ok(&mut spec.features.entry(row.to_owned()).or_default().multipliers),
        other => Err(format!("`{other}` holds no model weights")),
    }
}

/// The weights with `row` of `table`, its `model` cell, or one `spelling` of a harness's family
/// `model` removed. A missing one changes nothing.
fn remove(spec: &mut DispatchWeightsSpec, table: &str, row: &str, model: Option<&str>, spelling: Option<&str>) -> Result<(), String> {
    match (table, model, spelling) {
        ("harnesses", Some(model), Some(spelling)) => {
            let Some(harness) = spec.harnesses.get_mut(row) else { return Ok(()) };
            match harness.models.get(model).map(|names| names.without(spelling)) {
                Some(Some(left)) => drop(harness.models.insert(model.to_owned(), left)),
                Some(None) => drop(harness.models.remove(model)),
                None => {}
            }
        }
        (_, _, Some(_)) => return Err("a spelling is a version of a harness's family: give `harnesses`, the harness and the model".into()),
        ("models", None, None) => drop(spec.models.remove(row)),
        ("features", None, None) => drop(spec.features.remove(row)),
        ("harnesses", None, None) => drop(spec.harnesses.remove(row)),
        ("models", Some(model), None) => drop(spec.models.get_mut(row).and_then(|row| row.remove(model))),
        ("features", Some(model), None) => drop(spec.features.get_mut(row).and_then(|row| row.multipliers.remove(model))),
        ("harnesses", Some(model), None) => drop(spec.harnesses.get_mut(row).and_then(|harness| harness.models.remove(model))),
        (other, _, _) => return Err(format!("no weights table `{other}`")),
    }
    Ok(())
}

#[async_trait]
impl NativeVerb for Weigh {
    type Params = WeighParams;

    async fn run(&self, call: Call<'_>, params: &WeighParams) -> Result<Option<Value>, Failure> {
        let edit = |spec: &mut DispatchWeightsSpec| {
            if let Some(sentence) = &params.applies_when {
                if params.table != "features" {
                    return Err("only a feature row says when it applies".to_owned());
                }
                spec.features.entry(params.row.clone()).or_default().applies_when = Some(sentence.clone());
                if params.model.is_none() && params.weight.is_none() {
                    return Ok(());
                }
            }
            let weight = Weight(params.weight.ok_or_else(|| format!("a `{}` cell needs a weight", params.table))?);
            match (params.table.as_str(), params.model.as_deref()) {
                ("harnesses", None) => {
                    let harness = spec
                        .harnesses
                        .get_mut(&params.row)
                        .ok_or_else(|| format!("no harness `{}`: name a model it runs with `fleet.spell` first", params.row))?;
                    harness.weight = weight;
                }
                ("harnesses", Some(_)) => return Err("a harness's weight is its own: give no model".to_owned()),
                (_, None) => return Err(format!("a `{}` weight is a model's: name the model", params.table)),
                (table, Some(model)) => {
                    cell(spec, table, &params.row)?.insert(model.to_owned(), weight);
                }
            }
            Ok(())
        };
        rewrite(&*self.weights, &call, &edit).await
    }
}

#[async_trait]
impl NativeVerb for Spell {
    type Params = SpellParams;

    async fn run(&self, call: Call<'_>, params: &SpellParams) -> Result<Option<Value>, Failure> {
        let edit = |spec: &mut DispatchWeightsSpec| {
            let harness = spec
                .harnesses
                .entry(params.harness.clone())
                .or_insert_with(|| HarnessWeights { weight: Weight(1.0), models: Default::default() });
            let spelling = params.spelling.clone().unwrap_or_default();
            match params.weight {
                None => drop(harness.models.insert(params.model.clone(), FamilyNames::One(spelling))),
                Some(weight) => match harness.models.get_mut(&params.model) {
                    Some(names) => names.weigh(&spelling, Weight(weight)),
                    None => {
                        let names = FamilyNames::Weighted(std::collections::BTreeMap::from([(spelling, Weight(weight))]));
                        harness.models.insert(params.model.clone(), names);
                    }
                },
            }
            Ok(())
        };
        rewrite(&*self.weights, &call, &edit).await
    }
}

#[async_trait]
impl NativeVerb for Drop {
    type Params = DropParams;

    async fn run(&self, call: Call<'_>, params: &DropParams) -> Result<Option<Value>, Failure> {
        let edit =
            |spec: &mut DispatchWeightsSpec| remove(spec, &params.table, &params.row, params.model.as_deref(), params.spelling.as_deref());
        rewrite(&*self.weights, &call, &edit).await
    }
}

#[async_trait]
impl NativeVerb for Surface {
    type Params = SurfaceParams;

    async fn run(&self, call: Call<'_>, params: &SurfaceParams) -> Result<Option<Value>, Failure> {
        let surface = DispatchSurface::parse(&params.surface).map_err(Failure::Refused)?;
        let edit = |spec: &mut DispatchWeightsSpec| {
            spec.surface_default = surface;
            Ok(())
        };
        rewrite(&*self.weights, &call, &edit).await
    }
}
