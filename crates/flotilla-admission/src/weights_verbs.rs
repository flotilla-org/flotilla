//! The fleet's dispatch weights edited through binnacle's general table and verb surface (#4783):
//! the `fleet` subject is the fleet's DispatchWeights record (see `flotilla_store::register_subjects`),
//! and each verb here rewrites one cell of it, presented by `verbs/fleet.yaml`. Every weight shape
//! is provisional; the verbs edit whatever the record holds.
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_resources::{DispatchSurface, DispatchWeights, DispatchWeightsSpec, HarnessWeights, InputMeta, ResourceError, Weight};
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

/// Sets one weight: a capability's base weight for a model (`models`), a feature's multiplier
/// for a model (`features`), or a harness's own weight (`harnesses`, no model). Setting a weight
/// it already holds changes nothing.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "fleet.weigh", subject = "fleet", effect = "write", idempotent)]
struct WeighParams {
    /// `models`, `features` or `harnesses`.
    #[param(options("models", "features", "harnesses"))]
    table: String,
    /// The capability, the feature or the harness.
    row: String,
    /// The model; none for a harness's own weight.
    model: Option<String>,
    /// A finite number of at least 0. 0 excludes the model (or the harness).
    weight: f64,
}

/// Sets how a harness spells a model it runs, adding the model to those it runs; an empty
/// spelling runs the harness's default. A harness not yet named is added at weight 1.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "fleet.spell", subject = "fleet", effect = "write", idempotent)]
struct SpellParams {
    harness: String,
    model: String,
    spelling: Option<String>,
}

/// Removes one cell, or a whole row when no model is given.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "fleet.drop", subject = "fleet", effect = "destructive", idempotent)]
struct DropParams {
    #[param(options("models", "features", "harnesses"))]
    table: String,
    row: String,
    model: Option<String>,
}

/// Sets the surface a convoy started without `--surface` runs in.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "fleet.surface", subject = "fleet", effect = "write", idempotent)]
struct SurfaceParams {
    #[param(options("cli", "agent-view", "any"))]
    surface: String,
}

struct Weigh {
    weights: Arc<dyn KindKeyed<DispatchWeights>>,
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
        "features" => Ok(spec.features.entry(row.to_owned()).or_default()),
        other => Err(format!("`{other}` holds no model weights")),
    }
}

/// The weights with `row` of `table`, or its `model` cell, removed. A missing one changes nothing.
fn remove(spec: &mut DispatchWeightsSpec, table: &str, row: &str, model: Option<&str>) -> Result<(), String> {
    match (table, model) {
        ("models", None) => drop(spec.models.remove(row)),
        ("features", None) => drop(spec.features.remove(row)),
        ("harnesses", None) => drop(spec.harnesses.remove(row)),
        ("models", Some(model)) => drop(spec.models.get_mut(row).and_then(|row| row.remove(model))),
        ("features", Some(model)) => drop(spec.features.get_mut(row).and_then(|row| row.remove(model))),
        ("harnesses", Some(model)) => drop(spec.harnesses.get_mut(row).and_then(|harness| harness.models.remove(model))),
        (other, _) => return Err(format!("no weights table `{other}`")),
    }
    Ok(())
}

#[async_trait]
impl NativeVerb for Weigh {
    type Params = WeighParams;

    async fn run(&self, call: Call<'_>, params: &WeighParams) -> Result<Option<Value>, Failure> {
        let edit = |spec: &mut DispatchWeightsSpec| {
            let weight = Weight(params.weight);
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
            harness.models.insert(params.model.clone(), params.spelling.clone().unwrap_or_default());
            Ok(())
        };
        rewrite(&*self.weights, &call, &edit).await
    }
}

#[async_trait]
impl NativeVerb for Drop {
    type Params = DropParams;

    async fn run(&self, call: Call<'_>, params: &DropParams) -> Result<Option<Value>, Failure> {
        let edit = |spec: &mut DispatchWeightsSpec| remove(spec, &params.table, &params.row, params.model.as_deref());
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
