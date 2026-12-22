//! A start's preview: what the start's own resolution worked out, stopped before anything is
//! reserved, drawn or written, told as fields with their sources, odds, options and clashes.
use std::collections::BTreeMap;

use flotilla_protocol::{
    ConvoyPreview, ConvoyStartIntent, PreviewClash, PreviewField, PreviewOdds, PreviewOption, PreviewRefusal, PreviewSource, SourceKind,
};
use flotilla_resources::{
    CrewSource, DispatchSurface, DispatchWeightsSpec, InputRefusal, InputType, ResolvedCascade, WorkflowTemplate, WorkflowTemplateSpec,
};
use flotilla_store::{kind_ports::KindListed, StoreQuery};
use serde_json::Value;

use crate::{
    account_access::{account_choice, AccountChoice, Judged, RequesterAlternatives},
    agent_draw::{AccountsFor, Working},
    convoy_admission::{declared_shapes, PreparedConvoyAdmission, SAMPLED_LAYER as SAMPLED_SETTING_LAYER},
};
use flotilla_resources::definition_provenance::MATERIALIZED_PROJECT_ANNOTATION;

/// The step of the resolution in progress, which a refusal is told against.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Workflow,
    Agents,
    Placement,
}

/// What the draw was about to work from, kept so a refused draw still shows its options.
pub struct Drawing {
    pub workflow: WorkflowTemplateSpec,
    pub cascade: ResolvedCascade,
    pub weights: DispatchWeightsSpec,
    pub surface: DispatchSurface,
    pub surface_layer: String,
    pub features: Vec<flotilla_resources::ConvoyFeature>,
    pub accounts: BTreeMap<String, BTreeMap<String, AccountsFor>>,
}

/// What a preview keeps as the start's resolution runs.
#[derive(Default)]
pub struct PreviewLog {
    stage: Stage,
    unchecked: Vec<String>,
    drawing: Option<Drawing>,
    workings: BTreeMap<String, Working>,
    input_refusals: Vec<InputRefusal>,
    supposed: BTreeMap<String, String>,
}

impl PreviewLog {
    pub fn stage(&mut self, stage: Stage) {
        self.stage = stage;
    }

    pub fn unchecked(&mut self, what: &str) {
        if !self.unchecked.iter().any(|held| held == what) {
            self.unchecked.push(what.to_owned());
        }
    }

    pub fn drawing(&mut self, drawing: Drawing) {
        self.drawing = Some(drawing);
    }

    pub fn workings(&mut self, workings: BTreeMap<String, Working>) {
        self.workings = workings;
    }

    /// Settles `role`'s draw on `harness`, as a start that drew it would.
    pub fn suppose(&mut self, role: &str, harness: &str) {
        self.supposed.insert(role.to_owned(), harness.to_owned());
    }

    pub fn inputs(&mut self, refusals: Vec<InputRefusal>) {
        self.input_refusals = refusals;
    }

    pub fn supposed(&self) -> &BTreeMap<String, String> {
        &self.supposed
    }

    /// Each harness the draw left open for a role other than the one `workflow` settled on, with
    /// its chance.
    pub fn open_harnesses(&self, workflow: &WorkflowTemplateSpec) -> Vec<OpenHarness> {
        let settled: BTreeMap<&str, Option<&str>> = workflow
            .roles
            .iter()
            .chain(workflow.vessels.iter().flat_map(|vessel| &vessel.crew))
            .filter_map(|crew| match &crew.source {
                CrewSource::Agent { selector, .. } => Some((crew.role.as_str(), selector.adapter.as_deref())),
                _ => None,
            })
            .collect();
        self.workings
            .iter()
            .flat_map(|(role, working)| {
                let settled = settled.get(role.as_str()).copied().flatten();
                working.harness_odds.iter().filter(move |(harness, chance)| **chance > 0.0 && Some(harness.as_str()) != settled).map(
                    |(harness, chance)| OpenHarness { role: role.clone(), harness: harness.clone(), chance: *chance, outcome: Ok(None) },
                )
            })
            .collect()
    }
}

/// A harness the draw may settle a role on besides the one the preview resolved with, and what the
/// start would do with it: refuse, or place it elsewhere.
pub struct OpenHarness {
    pub role: String,
    pub harness: String,
    pub chance: f64,
    /// The placement it would take where that differs from the preview's.
    pub outcome: Result<Option<String>, String>,
}

impl OpenHarness {
    fn condition(&self) -> String {
        format!("if `{}` is drawn ({:.0}%)", self.harness, self.chance * 100.0)
    }
}

/// Each account requester's alternatives at its placement, their usage as the draw judges it, and
/// the start's account pins by role.
pub struct AccountAlternatives {
    pub alternatives: Vec<RequesterAlternatives>,
    pub judged: Judged,
    pub pins: BTreeMap<String, String>,
}

/// What the preview tells from.
pub struct Resolved<'a> {
    pub intent: &'a ConvoyStartIntent,
    pub log: PreviewLog,
    pub notes: Vec<String>,
    pub prepared: Result<&'a PreparedConvoyAdmission, &'a String>,
    pub accounts: Option<Result<AccountAlternatives, String>>,
    pub templates: &'a dyn KindListed<WorkflowTemplate>,
    pub namespace: &'a str,
    pub open: Vec<OpenHarness>,
}

/// A preview refused before its resolution began.
pub fn refused(reason: String) -> ConvoyPreview {
    ConvoyPreview { ready: false, refusals: vec![PreviewRefusal { field: None, role: None, reason }], ..Default::default() }
}

/// Where a cascade layer's value comes from.
fn source_of(layer: &str) -> PreviewSource {
    let kind = |kind| PreviewSource { kind, name: None, reason: None };
    match layer {
        "builtin" => kind(SourceKind::Builtin),
        "dispatch" | "convoy:ensure" => kind(SourceKind::Request),
        "convoy:workflow" => kind(SourceKind::Workflow),
        SAMPLED_SETTING_LAYER => kind(SourceKind::Draw),
        "change-request" => PreviewSource { reason: Some("a pull request is adopted".into()), ..kind(SourceKind::Computed) },
        _ => match layer.split_once(':') {
            Some(("fleet", name)) => PreviewSource { name: Some(name.to_owned()), ..kind(SourceKind::Fleet) },
            Some(("project", rest)) => {
                PreviewSource { name: Some(rest.split(':').next().unwrap_or(rest).to_owned()), ..kind(SourceKind::Project) }
            }
            _ => PreviewSource { reason: Some(layer.to_owned()), ..kind(SourceKind::Computed) },
        },
    }
}

fn source(kind: SourceKind) -> PreviewSource {
    PreviewSource { kind, name: None, reason: None }
}

fn field(name: &str, role: Option<&str>, label: &str) -> PreviewField {
    PreviewField { name: name.to_owned(), role: role.map(str::to_owned), label: label.to_owned(), ..Default::default() }
}

/// `odds` as a field's: its options by chance, and its value only when one remains.
fn drawn(field: &mut PreviewField, odds: &BTreeMap<String, f64>) {
    field.source = source(SourceKind::Draw);
    field.odds = odds.iter().map(|(value, chance)| PreviewOdds { value: value.clone(), chance: *chance }).collect();
    field.value = match odds.len() {
        1 => Value::String(odds.keys().next().cloned().unwrap_or_default()),
        _ => Value::Null,
    };
}

pub async fn document(resolved: Resolved<'_>) -> ConvoyPreview {
    let Resolved { intent, log, notes, prepared, accounts, templates, namespace, open } = resolved;
    let mut preview = ConvoyPreview { unchecked: log.unchecked.clone(), ..Default::default() };
    for refusal in &log.input_refusals {
        preview.refusals.push(PreviewRefusal { field: Some(format!("inputs.{}", refusal.input)), role: None, reason: refusal.to_string() });
    }
    if let Err(reason) = prepared {
        let role = reason.strip_prefix("role `").and_then(|rest| rest.split_once('`')).map(|(role, _)| role.to_owned());
        let field = match log.stage {
            Stage::Workflow => "workflow",
            Stage::Agents => "model",
            Stage::Placement => "placement",
        };
        preview.refusals.push(PreviewRefusal { field: Some(field.to_owned()), role, reason: reason.clone() });
    }
    let prepared = prepared.ok();
    let cascade =
        prepared.and_then(|prepared| prepared.workflow.cascade.as_deref()).or(log.drawing.as_ref().map(|drawing| &drawing.cascade));
    let workflow = prepared.map(|prepared| &prepared.workflow).or(log.drawing.as_ref().map(|drawing| &drawing.workflow));

    preview.fields.push(workflow_field(intent, prepared, cascade, templates, namespace).await);
    if let Some(drawing) = &log.drawing {
        for role in agent_roles(workflow.unwrap_or(&drawing.workflow)) {
            preview.fields.extend(role_fields(intent, drawing, &log.workings, cascade, &role, &notes));
        }
        preview.fields.push(surface_field(intent, drawing, workflow.unwrap_or(&drawing.workflow)));
    }
    if let Some(Ok(AccountAlternatives { alternatives, judged, pins })) = &accounts {
        for alternative in alternatives {
            let role = &alternative.requester.role;
            let mut account = field("account", Some(role), "Account");
            match account_choice(alternative, pins.get(role).map(String::as_str), judged) {
                Ok(AccountChoice::Pinned(credential)) => {
                    account.value = Value::String(credential.0.to_string());
                    account.source = source(SourceKind::Request);
                }
                Ok(AccountChoice::Draw { usable, weights }) => {
                    let total: f64 = weights.iter().sum();
                    let odds = usable.iter().zip(&weights).map(|(credential, weight)| (credential.0.to_string(), weight / total)).collect();
                    drawn(&mut account, &odds);
                }
                Err(reason) => {
                    preview.refusals.push(PreviewRefusal { field: Some("account".into()), role: Some(role.clone()), reason });
                }
            }
            account.options = alternative
                .candidates
                .keys()
                .map(|credential| PreviewOption { value: credential.0.to_string(), ..Default::default() })
                .collect();
            account.notes = alternative.exclusions.iter().map(|(credential, reason)| format!("{}: {reason}", credential.0)).collect();
            preview.fields.push(account);
        }
    }
    if let Some(Err(reason)) = accounts {
        preview.refusals.push(PreviewRefusal { field: Some("account".into()), role: None, reason });
    }
    if let Some(prepared) = prepared {
        let mut placement = placement_field(intent, prepared);
        for open in &open {
            match &open.outcome {
                Ok(None) => {}
                Ok(Some(elsewhere)) => {
                    placement.notes.push(format!("{} for role `{}`: placed on `{elsewhere}`", open.condition(), open.role));
                }
                Err(reason) => preview.refusals.push(PreviewRefusal {
                    field: Some("harness".into()),
                    role: Some(open.role.clone()),
                    reason: format!("{}: {reason}", open.condition()),
                }),
            }
        }
        preview.fields.push(placement);
        let mut needs = field("needs", None, "Needs");
        let union: std::collections::BTreeSet<String> = prepared
            .workflow
            .vessels
            .iter()
            .flat_map(|vessel| vessel.needs.iter().chain(vessel.crew.iter().flat_map(|crew| &crew.needs)))
            .map(ToString::to_string)
            .collect();
        needs.value = union.into_iter().map(Value::String).collect();
        needs.source = source(if intent.needs.is_empty() { SourceKind::Computed } else { SourceKind::Request });
        preview.fields.push(needs);
        let mut promises = field("promises", None, "Promises");
        promises.value = serde_json::to_value(&prepared.spec.promises).unwrap_or_default();
        promises.source = source(if intent.promises.is_empty() { SourceKind::Workflow } else { SourceKind::Request });
        preview.fields.push(promises);
    }
    let mut features = field("features", None, "Features");
    features.value = intent.features.iter().cloned().map(Value::String).collect();
    features.source = source(if intent.features.is_empty() { SourceKind::Unset } else { SourceKind::Request });
    features.notes = notes.iter().filter(|note| note.starts_with("feature `")).cloned().collect();
    preview.fields.push(features);
    if let Some(workflow) = workflow {
        preview.fields.extend(input_fields(intent, workflow));
    }
    preview.ready = preview.refusals.is_empty();
    preview
}

/// The agent roles of `workflow`, each once, with the capability it is chosen for.
struct AgentRole {
    role: String,
    capability: String,
    harness: Option<String>,
}

fn agent_roles(workflow: &WorkflowTemplateSpec) -> Vec<AgentRole> {
    let mut roles: Vec<AgentRole> = Vec::new();
    for crew in workflow.roles.iter().chain(workflow.vessels.iter().flat_map(|vessel| &vessel.crew)) {
        if let CrewSource::Agent { selector, .. } = &crew.source {
            if !roles.iter().any(|held| held.role == crew.role) {
                roles.push(AgentRole {
                    role: crew.role.clone(),
                    capability: selector.capability.clone(),
                    harness: selector.adapter.clone(),
                });
            }
        }
    }
    roles
}

async fn workflow_field(
    intent: &ConvoyStartIntent,
    prepared: Option<&PreparedConvoyAdmission>,
    cascade: Option<&ResolvedCascade>,
    templates: &dyn KindListed<WorkflowTemplate>,
    namespace: &str,
) -> PreviewField {
    let mut workflow = field("workflow", None, "Task");
    let setting = cascade.map(|cascade| cascade.workflow(intent.standing_role.as_deref()));
    workflow.value = match (prepared, setting, &intent.workflow_ref) {
        (Some(prepared), _, _) => Value::String(prepared.spec.workflow_ref.clone()),
        (None, Some(setting), _) => Value::String(setting.value.clone()),
        (None, None, Some(requested)) => Value::String(requested.clone()),
        (None, None, None) => Value::Null,
    };
    workflow.source = match (setting, &intent.workflow_ref) {
        (_, Some(_)) => source(SourceKind::Request),
        (Some(setting), None) => source_of(&setting.layer),
        (None, None) => source(SourceKind::Unset),
    };
    let chain = cascade.map(|cascade| cascade.project_chain.clone()).unwrap_or_else(|| vec![intent.project_ref.clone()]);
    let query = StoreQuery {
        field_values: BTreeMap::from([(format!("metadata.annotations.\"{MATERIALIZED_PROJECT_ANNOTATION}\""), chain.to_vec())]),
        include_replicas: true,
        ..Default::default()
    };
    // The builtins come from the code, never the store; a project's own come materialized under
    // `<project>--<name>`.
    let builtins = flotilla_resources::builtin_workflow_templates().into_iter().map(|(name, spec)| (name.to_owned(), None, spec));
    let found = templates.query(namespace, &query).await.unwrap_or_default().into_iter().filter_map(|template| {
        let owner = template.object.metadata.annotations.get(MATERIALIZED_PROJECT_ANNOTATION)?.clone();
        let short = template.object.metadata.name.strip_prefix(&format!("{owner}--"))?.to_owned();
        Some((short, Some(owner), template.object.spec))
    });
    let mut options: BTreeMap<String, (usize, PreviewOption)> = BTreeMap::new();
    for (value, owner, spec) in builtins.chain(found) {
        let start = spec.start.as_ref();
        let option = PreviewOption {
            value: value.clone(),
            label: start.map(|start| start.label.clone()),
            help: start.and_then(|start| start.help.clone()),
            prompt: start.and_then(|start| start.prompt.clone()),
            offered: Some(start.is_some()),
            clashes: capability_clashes(intent, &spec),
        };
        // A project's own workflow wins over a builtin of its name, and the nearest project's (the
        // chain's last) over a farther one's, as a start finds it.
        let rank = owner.map_or(0, |owner| 1 + chain.iter().position(|held| *held == owner).unwrap_or(0));
        if options.get(&value).is_none_or(|(held, _)| *held < rank) {
            options.insert(value, (rank, option));
        }
    }
    workflow.options = options.into_values().map(|(_, option)| option).collect();
    workflow
}

/// A workflow without an agent of each capability the request pins clashes with that pin.
fn capability_clashes(intent: &ConvoyStartIntent, workflow: &WorkflowTemplateSpec) -> Vec<PreviewClash> {
    let roles = agent_roles(workflow);
    intent
        .agent_overrides
        .iter()
        .filter(|choice| !roles.iter().any(|role| role.capability == choice.capability))
        .map(|choice| PreviewClash {
            field: "harness".into(),
            role: None,
            reason: format!("this workflow has no agent of capability `{}`", choice.capability),
        })
        .collect()
}

fn role_fields(
    intent: &ConvoyStartIntent,
    drawing: &Drawing,
    workings: &BTreeMap<String, Working>,
    cascade: Option<&ResolvedCascade>,
    role: &AgentRole,
    notes: &[String],
) -> Vec<PreviewField> {
    let weights = &drawing.weights;
    let request = intent.agent_overrides.iter().find(|choice| choice.capability == role.capability);
    let requested_harness = request.and_then(|choice| choice.adapter.as_deref());
    let requested_model = request.and_then(|choice| choice.model.as_deref());
    let requested_surface = intent.surface.as_deref().and_then(|surface| DispatchSurface::parse(surface).ok());
    let working = workings.get(&role.role);
    let setting = |name: &str| cascade.and_then(|cascade| cascade.settings.get(&format!("roles.{}.{name}", role.role)));
    let settled = |field: &mut PreviewField, name: &str, requested: Option<&str>, odds: Option<&BTreeMap<String, f64>>| match setting(name)
    {
        Some(setting) if setting.layer == SAMPLED_SETTING_LAYER => drawn(field, odds.unwrap_or(&BTreeMap::new())),
        Some(setting) => {
            field.value = Value::String(setting.value.clone());
            field.source = source_of(&setting.layer);
        }
        None => match requested {
            Some(value) => {
                field.value = Value::String(value.to_owned());
                field.source = source(SourceKind::Request);
            }
            None => field.source = source(SourceKind::Unset),
        },
    };

    let mut harness = field("harness", Some(&role.role), "Harness");
    settled(&mut harness, "agent", requested_harness, working.map(|working| &working.harness_odds));
    harness.options = weights
        .harnesses
        .keys()
        .map(|name| PreviewOption {
            value: name.clone(),
            clashes: crate::agent_draw::clash(weights, name, requested_model, requested_surface, &declared_shapes)
                .map(|reason| {
                    clash_with(
                        if requested_model.is_some_and(|model| reason.contains(model)) { "model" } else { "surface" },
                        &role.role,
                        reason,
                    )
                })
                .into_iter()
                .collect(),
            ..Default::default()
        })
        .collect();
    if let Some(requested) = requested_harness.filter(|harness| !weights.harnesses.contains_key(*harness)) {
        harness.notes.push(format!("the dispatch weights do not name {requested}: what it runs is not known"));
    }
    let prefix = format!("role `{}`: ", role.role);
    harness.notes.extend(notes.iter().filter_map(|note| note.strip_prefix(&prefix)).map(str::to_owned));

    let mut model = field("model", Some(&role.role), "Model");
    settled(&mut model, "model", requested_model, working.map(|working| &working.models));
    let mut families: std::collections::BTreeSet<&String> = weights.harnesses.values().flat_map(|harness| harness.models.keys()).collect();
    if let Some((_, row)) = weights.base_row(&role.capability) {
        families.extend(row.keys());
    }
    model.options = families
        .into_iter()
        .map(|family| PreviewOption {
            value: family.clone(),
            clashes: requested_harness
                .and_then(|harness| crate::agent_draw::clash(weights, harness, Some(family), None, &declared_shapes))
                .map(|reason| clash_with("harness", &role.role, reason))
                .into_iter()
                .collect(),
            ..Default::default()
        })
        .collect();
    if let Some(requested) = requested_model.filter(|model| !crate::agent_draw::known_model(weights, model)) {
        model.notes.push(format!("the dispatch weights do not name {requested}: which harness runs it is not known"));
    }
    if let Some(working) = working {
        model.notes.extend(working.dropped_models.iter().map(|dropped| format!("{}: {}", dropped.name, dropped.reason)));
        harness.notes.extend(working.dropped_harnesses.iter().map(|dropped| format!("{}: {}", dropped.name, dropped.reason)));
    }

    let mut shape = field("shape", Some(&role.role), "Session shape");
    settled(&mut shape, "shape", request.and_then(|choice| choice.shape.as_deref()), None);
    let shape_harness = setting("agent").map(|setting| setting.value.clone()).or_else(|| role.harness.clone());
    if let Some(shape_harness) = shape_harness.filter(|_| harness.odds.len() <= 1) {
        shape.options = declared_shapes(&shape_harness).into_iter().map(|value| PreviewOption { value, ..Default::default() }).collect();
    }
    vec![harness, model, shape]
}

fn clash_with(field: &str, role: &str, reason: String) -> PreviewClash {
    PreviewClash { field: field.to_owned(), role: Some(role.to_owned()), reason }
}

fn surface_field(intent: &ConvoyStartIntent, drawing: &Drawing, workflow: &WorkflowTemplateSpec) -> PreviewField {
    let mut surface = field("surface", None, "Surface");
    surface.value = Value::String(drawing.surface.as_str().to_owned());
    surface.source = source_of(&drawing.surface_layer);
    let pinned: Vec<(String, String)> = agent_roles(workflow)
        .into_iter()
        .filter_map(|role| {
            let choice = intent.agent_overrides.iter().find(|choice| choice.capability == role.capability)?;
            Some((role.role, choice.adapter.clone()?))
        })
        .collect();
    surface.options = [DispatchSurface::Cli, DispatchSurface::AgentView, DispatchSurface::Any]
        .into_iter()
        .map(|option| PreviewOption {
            value: option.as_str().to_owned(),
            clashes: pinned
                .iter()
                .filter_map(|(role, harness)| {
                    crate::agent_draw::clash(&drawing.weights, harness, None, Some(option), &declared_shapes)
                        .map(|reason| clash_with("harness", role, reason))
                })
                .collect(),
            ..Default::default()
        })
        .collect();
    surface
}

fn placement_field(intent: &ConvoyStartIntent, prepared: &PreparedConvoyAdmission) -> PreviewField {
    let mut placement = field("placement", None, "Machine");
    let decision = prepared.placement_decision.as_ref().or(prepared.vessel_placements.values().next().map(|(_, decision)| decision));
    let Some(decision) = decision else {
        placement.source = source(SourceKind::Unset);
        return placement;
    };
    placement.value = Value::String(decision.kind.clone());
    placement.source = match &intent.placement_policy {
        Some(_) => source(SourceKind::Request),
        None => PreviewSource {
            kind: SourceKind::Computed,
            name: None,
            reason: Some(format!("{} of {} viable, on {}", 1, 1 + decision.viable_not_selected.len(), decision.target_host.display_name)),
        },
    };
    placement.options = std::iter::once(decision.kind.clone())
        .chain(decision.viable_not_selected.iter().map(|viable| viable.kind.clone()))
        .map(|value| PreviewOption { value, ..Default::default() })
        .collect();
    placement.notes = decision.refused_candidates.iter().map(|refused| format!("{}: {}", refused.kind, refused.reason)).collect();
    placement
}

fn input_fields(intent: &ConvoyStartIntent, workflow: &WorkflowTemplateSpec) -> Vec<PreviewField> {
    workflow
        .inputs
        .iter()
        .map(|input| {
            let mut field = field(&format!("inputs.{}", input.name), None, input.label.as_deref().unwrap_or(&input.name));
            field.input_type = Some(input.input_type.as_str().to_owned());
            field.required = Some(input.is_required());
            field.description = input.description.clone();
            let given = intent.inputs.iter().find(|(name, _)| *name == input.name).map(|(_, value)| value);
            (field.value, field.source) = match (given, &input.default) {
                (Some(value), _) => (Value::String(value.clone()), source(SourceKind::Request)),
                (None, Some(default)) => (Value::String(default.clone()), source(SourceKind::Workflow)),
                (None, None) => (Value::Null, source(SourceKind::Unset)),
            };
            if input.input_type == InputType::Choice {
                field.options = input.options.iter().map(|value| PreviewOption { value: value.clone(), ..Default::default() }).collect();
            }
            field
        })
        .collect()
}
