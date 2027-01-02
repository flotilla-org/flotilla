//! A start's preview: what the start's own resolution worked out, stopped before anything is
//! reserved, drawn or written, told as fields with their sources, odds, options and clashes.
use std::collections::{BTreeMap, BTreeSet};

use flotilla_protocol::{
    provider::Room, ConvoyPreview, ConvoyStartIntent, FulfilmentAllocationCandidate, PreviewClash, PreviewField, PreviewOdds,
    PreviewOption, PreviewRefusal, PreviewSource, SourceKind,
};
use flotilla_resources::{
    CapabilityNeed, CrewSource, DispatchSurface, DispatchWeightsSpec, InputRefusal, InputType, Project, ResolvedCascade, ResourceObject,
    WorkflowTemplate, WorkflowTemplateSpec,
};
use flotilla_store::{kind_ports::KindListed, StoreQuery};
use serde_json::Value;

use crate::{
    account_access::{weigh_accounts, Judged, RequesterAlternatives, CONVOY_START_PIN},
    agent_draw::{AccountsFor, Working},
    convoy_admission::{declared_shapes, PreparedConvoyAdmission, SAMPLED_LAYER as SAMPLED_SETTING_LAYER},
};
use flotilla_resources::definition_provenance::MATERIALIZED_PROJECT_ANNOTATION;

/// The step of the resolution in progress, which a refusal is told against.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Project,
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
    machines: BTreeMap<String, BTreeMap<String, Machine>>,
    escalates: bool,
}

/// A fulfilment kind as placement judged it.
#[derive(Debug, Clone, Default)]
pub struct Machine {
    /// The name people know its host by; empty when no host drives it.
    pub host: String,
    /// Which of its host's kinds it is.
    pub way: String,
    /// The work runs in a sandbox there, not on the machine itself.
    pub sandbox: bool,
    /// Why the start cannot be placed on it.
    pub refused: Option<String>,
    /// When it is taken, though it was passed over.
    pub condition: Option<String>,
    /// What its drydockd said of its room, for a drydock's kind a start could use.
    pub room: Option<Room>,
    /// Its host is declared single-tenant. Known only of a machine a start could use.
    pub dedicated: bool,
}

impl Machine {
    /// `kind` on the host `host_ref`, known as `host`. A kind the host made is named for the
    /// host's record, which tells a person nothing.
    pub fn new(kind: &str, host_ref: &str, host: String, sandbox: bool) -> Self {
        let way = kind.strip_suffix(host_ref).map_or(kind, |way| way.trim_end_matches("-on-").trim_end_matches('-'));
        Self { host, way: way.to_owned(), sandbox, ..Self::default() }
    }

    fn name(&self) -> Option<String> {
        Some(self.host.clone()).filter(|host| !host.is_empty())
    }

    /// Its drydockd has no room for the start now.
    fn full(&self) -> bool {
        matches!(self.room, Some(Room::No { .. }))
    }

    /// Why its drydockd did not say it has room, in drydockd's words.
    fn room_unsaid(&self) -> Option<String> {
        self.room.as_ref().and_then(Room::why_not)
    }
}

/// The machines and agents among a request's choices that do not go together, with why.
#[derive(Debug, Default)]
pub struct MachineClashes {
    /// By fulfilment kind: the agent choices that rule it out, each a field and its capability.
    pub machines: BTreeMap<String, (Vec<(String, String)>, String)>,
    /// By capability and harness: why the chosen machine cannot run it.
    pub harnesses: BTreeMap<(String, String), String>,
}

impl PreviewLog {
    /// Where a vessel could be placed. A vessel split after this is judged again in its parts.
    pub fn machines(&mut self, vessel: &str, machines: BTreeMap<String, Machine>) {
        self.machines.insert(vessel.to_owned(), machines);
    }

    pub fn split(&mut self, vessel: &str) {
        self.machines.remove(vessel);
    }

    /// The machine chosen is taken only with a reason.
    pub fn escalates(&mut self) {
        self.escalates = true;
    }

    /// Every machine, refused where any vessel is: a request chooses one for them all.
    pub fn all_machines(&self) -> BTreeMap<String, Machine> {
        let mut all: BTreeMap<String, Machine> = BTreeMap::new();
        for (kind, machine) in self.machines.values().flatten() {
            let held = all.entry(kind.clone()).or_insert_with(|| machine.clone());
            let worse = |machine: &Machine| (machine.refused.is_some(), machine.full(), machine.room_unsaid().is_some());
            if worse(machine) > worse(held) {
                *held = machine.clone();
            }
        }
        all
    }

    /// Each capability and harness `intent` could choose that goes with the model it chose.
    pub fn harness_choices(&self, intent: &ConvoyStartIntent) -> Vec<(String, String)> {
        let Some(drawing) = &self.drawing else { return Vec::new() };
        let mut capabilities: Vec<String> = agent_roles(&drawing.workflow).into_iter().map(|role| role.capability).collect();
        capabilities.dedup();
        capabilities
            .into_iter()
            .flat_map(|capability| {
                let request = intent.agent_overrides.iter().find(|choice| choice.capability == capability);
                let model = request.and_then(|choice| choice.model.clone());
                drawing
                    .weights
                    .harnesses
                    .keys()
                    .filter(move |harness| {
                        crate::agent_draw::clash(&drawing.weights, harness, model.as_deref(), None, &declared_shapes).is_none()
                    })
                    .map(move |harness| (capability.clone(), harness.clone()))
            })
            .collect()
    }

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
    pub project_source: SourceKind,
    pub projects: &'a [ResourceObject<Project>],
    pub log: PreviewLog,
    pub notes: Vec<String>,
    pub prepared: Result<&'a PreparedConvoyAdmission, &'a String>,
    pub accounts: Option<Result<AccountAlternatives, String>>,
    pub templates: &'a dyn KindListed<WorkflowTemplate>,
    pub namespace: &'a str,
    pub open: Vec<OpenHarness>,
    pub clashes: MachineClashes,
}

/// A preview refused before its resolution began.
pub fn refused(reason: String) -> ConvoyPreview {
    ConvoyPreview { ready: false, refusals: vec![PreviewRefusal { reason, ..Default::default() }], ..Default::default() }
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
    let Resolved { intent, project_source, projects, log, notes, prepared, accounts, templates, namespace, open, clashes } = resolved;
    let mut preview = ConvoyPreview { unchecked: log.unchecked.clone(), ..Default::default() };
    for refusal in &log.input_refusals {
        let field = Some(format!("inputs.{}", refusal.input));
        preview.refusals.push(PreviewRefusal { field, reason: refusal.to_string(), ..Default::default() });
    }
    let mut machines = log.all_machines();
    for candidate in prepared.iter().flat_map(|prepared| placement_candidates(prepared)).filter(|candidate| candidate.single_tenant) {
        if let Some(machine) = machines.get_mut(&candidate.kind) {
            machine.dedicated = true;
        }
    }
    let (account_fields, account_refusals) = account_fields(accounts);
    if let Err(reason) = prepared {
        // Resolved again without its account pins it was not refused: they are why it is.
        match account_refusals.is_empty() {
            true => preview.refusals.push(resolution_refusal(intent, &log, &machines, &clashes, reason)),
            false => preview.refusals.extend(account_refusals.clone()),
        }
    }
    let prepared = prepared.ok();
    let cascade =
        prepared.and_then(|prepared| prepared.workflow.cascade.as_deref()).or(log.drawing.as_ref().map(|drawing| &drawing.cascade));
    let workflow = prepared.map(|prepared| &prepared.workflow).or(log.drawing.as_ref().map(|drawing| &drawing.workflow));

    preview.fields.push(project_field(intent, project_source, projects));
    preview.fields.push(workflow_field(intent, prepared, cascade, projects, templates, namespace).await);
    if let Some(drawing) = &log.drawing {
        for role in agent_roles(workflow.unwrap_or(&drawing.workflow)) {
            preview.fields.extend(role_fields(intent, drawing, &log.workings, cascade, &role, &notes, &clashes));
        }
        preview.fields.push(surface_field(intent, drawing, workflow.unwrap_or(&drawing.workflow)));
    }
    preview.fields.extend(account_fields);
    if prepared.is_some() {
        preview.refusals.extend(account_refusals);
    }
    let mut placement = placement_field(intent, prepared, &log, &machines, &clashes);
    for open in &open {
        match &open.outcome {
            Ok(None) => {}
            Ok(Some(elsewhere)) => {
                placement.notes.push(format!("{} for role `{}`: placed on `{elsewhere}`", open.condition(), open.role));
            }
            Err(reason) => {
                let told = placement_told(intent, &refused_machines(reason, &machines), &machines, "no machine here");
                let (summary, details) = told.unzip();
                preview.refusals.push(PreviewRefusal {
                    field: Some("harness".into()),
                    role: Some(open.role.clone()),
                    reason: format!("{}: {reason}", open.condition()),
                    summary: summary.map(|summary| format!("If {} is drawn ({:.0}%), {summary}", open.harness, open.chance * 100.0)),
                    details: details.unwrap_or_default(),
                });
            }
        }
    }
    preview.fields.push(placement);
    if log.escalates || intent.escalation_reason.is_some() {
        let mut escalation = field("escalation_reason", None, "Reason for this machine");
        escalation.required = Some(log.escalates || prepared.is_some());
        escalation.value = intent.escalation_reason.clone().map_or(Value::Null, Value::String);
        escalation.source = source(if intent.escalation_reason.is_some() { SourceKind::Request } else { SourceKind::Unset });
        preview.fields.push(escalation);
    }
    let mut needs = field("needs", None, "Needs");
    needs.source = source(if intent.needs.is_empty() { SourceKind::Computed } else { SourceKind::Request });
    needs.value = match prepared {
        Some(prepared) => {
            let crew_needs =
                |vessel: &'_ flotilla_resources::VesselRequirement| vessel.every_need().map(ToString::to_string).collect::<Vec<_>>();
            let union: BTreeSet<String> = prepared.workflow.vessels.iter().flat_map(crew_needs).collect();
            union.into_iter().map(Value::String).collect()
        }
        None => intent.needs.iter().cloned().map(Value::String).collect(),
    };
    preview.fields.push(needs);
    let mut promises = field("promises", None, "Promises");
    promises.source = source(if intent.promises.is_empty() { SourceKind::Workflow } else { SourceKind::Request });
    promises.value = match prepared {
        Some(prepared) => serde_json::to_value(&prepared.spec.promises),
        None => serde_json::to_value(&intent.promises),
    }
    .unwrap_or_default();
    preview.fields.push(promises);
    preview.fields.push(features_field(intent, &log, &notes));
    let mut title = field("title", None, "Title");
    title.value = intent.title.clone().map_or(Value::Null, Value::String);
    title.source = match &intent.title {
        Some(_) => source(SourceKind::Request),
        None if intent.issues.is_empty() => computed("the first message, cut short".to_owned()),
        None => computed("the issue's title and number".to_owned()),
    };
    preview.fields.push(title);
    if let Some(workflow) = workflow {
        preview.fields.extend(input_fields(intent, workflow));
    }
    preview.ready = preview.refusals.is_empty();
    preview
}

fn computed(reason: String) -> PreviewSource {
    PreviewSource { kind: SourceKind::Computed, name: None, reason: Some(reason) }
}

/// The resolution's own refusal, tied to the field it is about: the choice it would not refuse
/// without, where one was found.
fn resolution_refusal(
    intent: &ConvoyStartIntent,
    log: &PreviewLog,
    machines: &BTreeMap<String, Machine>,
    clashes: &MachineClashes,
    reason: &str,
) -> PreviewRefusal {
    let mut role = reason.strip_prefix("role `").and_then(|rest| rest.split_once('`')).map(|(role, _)| role.to_owned());
    let mut reason = reason.to_owned();
    let refused: Vec<(&str, &str)> = machines
        .iter()
        .filter_map(|(kind, machine)| Some((kind.as_str(), machine.refused.as_deref().or(machine.condition.as_deref())?)))
        .collect();
    let told = (log.stage == Stage::Placement && !log.escalates).then(|| placement_told(intent, &refused, machines, "No machine here"));
    let told = told.flatten().or_else(|| match log.stage {
        Stage::Agents => Some((undrawn_model(intent, log, role.as_deref()?)?, vec![reason.clone()])),
        _ => None,
    });
    let (summary, details) = told.unzip();
    let field = match log.stage {
        Stage::Project => "project",
        Stage::Workflow => "workflow",
        Stage::Agents => "model",
        Stage::Placement if log.escalates => "escalation_reason",
        Stage::Placement => match (&intent.placement_policy, clashes.machines.values().next()) {
            (Some(pinned), _) => {
                // The start's reason tells of every machine; this one's is the one that matters.
                if let Some((machine, refused)) = machines.get(pinned).and_then(|machine| Some((machine, machine.refused.as_ref()?))) {
                    reason = format!("{}: {refused}", if machine.host.is_empty() { pinned } else { &machine.host });
                }
                "placement"
            }
            (None, Some((choices, _))) => {
                let (field, capability) = &choices[0];
                role = role_of(log, capability);
                match field.as_str() {
                    "model" => "model",
                    _ => "harness",
                }
            }
            (None, None) => "placement",
        },
    };
    PreviewRefusal { field: Some(field.to_owned()), role, reason, summary, details: details.unwrap_or_default() }
}

/// What `role`'s model needs beside it, where it was chosen alone and no draw settles on it.
fn undrawn_model(intent: &ConvoyStartIntent, log: &PreviewLog, role: &str) -> Option<String> {
    let drawing = log.drawing.as_ref()?;
    let role = agent_roles(&drawing.workflow).into_iter().find(|held| held.role == role)?;
    let choice = intent.agent_overrides.iter().find(|choice| choice.capability == role.capability && choice.adapter.is_none())?;
    let model = choice.model.as_deref()?;
    crate::agent_draw::model_never_drawn(&drawing.weights, &role.capability, model)?;
    let accounts = drawing.accounts.get(&role.role).cloned().unwrap_or_default();
    let runs = crate::agent_draw::harnesses_running(&drawing.weights, model, drawing.surface, &declared_shapes, &accounts);
    (!runs.is_empty()).then(|| format!("{model} is never drawn: choose its harness too ({})", runs.join(" or ")))
}

/// The needs a machine's refusal says it does not cover; none for one refused for another reason.
fn uncovered(refused: &str) -> BTreeSet<CapabilityNeed> {
    let needs = refused.strip_prefix("uncovered ").unwrap_or_default();
    needs.split('`').skip(1).step_by(2).filter_map(|need| need.parse().ok()).collect()
}

/// Each machine a start's refusal tells of, with why that one does not take it.
fn refused_machines<'a>(reason: &'a str, machines: &'a BTreeMap<String, Machine>) -> Vec<(&'a str, &'a str)> {
    let Some((_, told)) = reason.split_once("; candidates: ") else { return Vec::new() };
    let mut starts: Vec<(usize, &str)> = machines
        .keys()
        .filter_map(|kind| {
            let named = format!("{kind}: ");
            let at = told.match_indices(&named).map(|(at, _)| at).find(|at| *at == 0 || told[..*at].ends_with("; "))?;
            Some((at, kind.as_str()))
        })
        .collect();
    starts.sort_unstable();
    let ends = starts.iter().skip(1).map(|(at, _)| at - "; ".len()).chain([told.len()]);
    starts.iter().zip(ends).map(|((at, kind), end)| (*kind, &told[at + kind.len() + ": ".len()..end])).collect()
}

/// Why the machine `intent` chose, or with none chosen every machine, does not take the start: in
/// one line that calls none of them `nobody`, and a line for each. None while one might.
fn placement_told(
    intent: &ConvoyStartIntent,
    refused: &[(&str, &str)],
    machines: &BTreeMap<String, Machine>,
    nobody: &str,
) -> Option<(String, Vec<String>)> {
    let label = |kind: &str| machines.get(kind).and_then(|machine| machine_label(machines, machine)).unwrap_or_else(|| kind.to_owned());
    if let Some(pinned) = &intent.placement_policy {
        let (kind, reason) = refused.iter().find(|(kind, _)| kind == pinned)?;
        let needs: Vec<String> = uncovered(reason).iter().map(in_words).collect();
        return (!needs.is_empty()).then(|| (format!("{} lacks {}", label(kind), needs.join(" and ")), vec![(*reason).to_owned()]));
    }
    if refused.is_empty() || refused.len() < machines.len() {
        return None;
    }
    let mut lacks: BTreeMap<CapabilityNeed, usize> = BTreeMap::new();
    for need in refused.iter().flat_map(|(_, reason)| uncovered(reason)) {
        *lacks.entry(need).or_default() += 1;
    }
    let most = lacks.values().copied().max().unwrap_or(0);
    let needs: Vec<String> = lacks.iter().filter(|(_, count)| **count == most).map(|(need, _)| in_words(need)).collect();
    let summary = match most {
        0 => format!("{nobody} can take this"),
        most if most == refused.len() => format!("{nobody} has {}", needs.join(" or ")),
        most => format!(
            "{nobody} can take this: {most} of {} {} {}",
            refused.len(),
            if most == 1 { "lacks" } else { "lack" },
            needs.join(" and ")
        ),
    };
    Some((summary, refused.iter().map(|(kind, reason)| format!("{}: {reason}", label(kind))).collect()))
}

fn in_words(need: &CapabilityNeed) -> String {
    match need {
        CapabilityNeed::Harness { adapter, minimum_version } => format!("{adapter} {minimum_version} or newer"),
        CapabilityNeed::Capability(capability) => capability.strip_prefix("harness:").unwrap_or(capability).to_owned(),
        CapabilityNeed::Platform(platform) => format!("the {platform} platform"),
        CapabilityNeed::GuiSession => "a graphical session".to_owned(),
        CapabilityNeed::Gpu => "a GPU".to_owned(),
        CapabilityNeed::HostDevices => "access to its host's devices".to_owned(),
        CapabilityNeed::Network(network) => format!("{network} network access"),
        CapabilityNeed::HostAccountReach => "access to its host's account".to_owned(),
        CapabilityNeed::ContainerRuntime => "a container runtime".to_owned(),
        CapabilityNeed::Toolchain(toolchain) => format!("the {toolchain} toolchain"),
    }
}

/// Each machine the start could be placed on, as placement weighed it.
fn placement_candidates(prepared: &PreparedConvoyAdmission) -> impl Iterator<Item = &FulfilmentAllocationCandidate> {
    let vessels = prepared.vessel_placements.values().map(|(_, decision)| decision);
    let decisions = prepared.placement_decision.iter().chain(vessels);
    decisions.filter_map(|decision| decision.allocation.as_ref()).flat_map(|allocation| &allocation.candidates)
}

/// What people call `machine`: its host, which of the host's ways it is where there are more, and
/// whether the host is a dedicated box.
fn machine_label(machines: &BTreeMap<String, Machine>, machine: &Machine) -> Option<String> {
    let name = machine.name()?;
    let shared = machines.values().filter(|other| other.host == machine.host).count() > 1;
    let about: Vec<&str> = shared.then_some(machine.way.as_str()).into_iter().chain(machine.dedicated.then_some("dedicated box")).collect();
    Some(if about.is_empty() { name } else { format!("{name} ({})", about.join(", ")) })
}

/// The first role chosen for `capability`.
fn role_of(log: &PreviewLog, capability: &str) -> Option<String> {
    agent_roles(&log.drawing.as_ref()?.workflow).into_iter().find(|role| role.capability == capability).map(|role| role.role)
}

/// Each requester's account, and why the start would refuse it.
fn account_fields(accounts: Option<Result<AccountAlternatives, String>>) -> (Vec<PreviewField>, Vec<PreviewRefusal>) {
    let (mut fields, mut refusals) = (Vec::new(), Vec::new());
    let refusal =
        |role: Option<&String>, reason| PreviewRefusal { field: Some("account".into()), role: role.cloned(), reason, ..Default::default() };
    let AccountAlternatives { alternatives, judged, pins } = match accounts {
        Some(Ok(accounts)) => accounts,
        Some(Err(reason)) => return (fields, vec![refusal(None, reason)]),
        None => return (fields, refusals),
    };
    for alternative in &alternatives {
        let role = &alternative.requester.role;
        let mut account = field("account", Some(role), "Account");
        let pin = pins.get(role);
        let (working, _) = weigh_accounts(alternative, pin.map(|pin| (pin.as_str(), CONVOY_START_PIN)), &judged);
        refusals.extend(working.refusal.clone().map(|reason| refusal(Some(role), reason)));
        match pin {
            Some(pin) => {
                account.value = Value::String(pin.clone());
                account.source = source(SourceKind::Request);
            }
            None if working.refusal.is_none() => drawn(&mut account, &working.odds),
            None => {}
        }
        account.options = working
            .candidates
            .iter()
            .map(|value| PreviewOption { value: value.clone(), refused: working.excluded.get(value).cloned(), ..Default::default() })
            .collect();
        fields.push(account);
    }
    (fields, refusals)
}

fn project_field(intent: &ConvoyStartIntent, kind: SourceKind, projects: &[ResourceObject<Project>]) -> PreviewField {
    let mut project = field("project", None, "Project");
    if !intent.project_ref.is_empty() {
        project.value = Value::String(intent.project_ref.clone());
    }
    project.source = source(kind);
    project.options = projects
        .iter()
        .map(|project| PreviewOption {
            value: project.metadata.name.clone(),
            label: Some(project.spec.display_name.clone()).filter(|name| !name.is_empty()),
            ..Default::default()
        })
        .collect();
    project
}

fn features_field(intent: &ConvoyStartIntent, log: &PreviewLog, notes: &[String]) -> PreviewField {
    let mut features = field("features", None, "Features");
    features.value = intent.features.iter().cloned().map(Value::String).collect();
    features.source = source(if intent.features.is_empty() { SourceKind::Unset } else { SourceKind::Request });
    features.notes = notes.iter().filter(|note| note.starts_with("feature `")).cloned().collect();
    if let Some(drawing) = &log.drawing {
        let rows = drawing.weights.features.iter();
        features.options =
            rows.map(|(value, row)| PreviewOption { value: value.clone(), help: row.applies_when.clone(), ..Default::default() }).collect();
    }
    features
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
    projects: &[ResourceObject<Project>],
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
        // A project's own workflow wins over a builtin of its name, and the nearest project's (the
        // chain's last) over a farther one's, as a start finds it.
        let rank = owner.map_or(0, |owner| 1 + chain.iter().position(|held| *held == owner).unwrap_or(0));
        if options.get(&value).is_none_or(|(held, _)| *held < rank) {
            let option = workflow_option(intent, &value, &spec);
            options.insert(value, (rank, option));
        }
    }
    // What a start would use, and what it would use were none chosen, may be the fleet's own
    // workflow: no project's, and no builtin.
    let nearest_default = chain.iter().rev().find_map(|name| {
        let project = projects.iter().find(|project| project.metadata.name == *name)?;
        Some(project.spec.default_workflow_ref.clone()).filter(|default| !default.is_empty())
    });
    for value in workflow.value.as_str().map(str::to_owned).into_iter().chain(nearest_default) {
        if options.contains_key(&value) {
            continue;
        }
        if let Ok(template) = templates.get(namespace, &value).await {
            if !template.metadata.annotations.contains_key(MATERIALIZED_PROJECT_ANNOTATION) {
                let option = workflow_option(intent, &value, &template.spec);
                options.insert(value, (0, option));
            }
        }
    }
    workflow.options = options.into_values().map(|(_, option)| option).collect();
    workflow
}

fn workflow_option(intent: &ConvoyStartIntent, value: &str, spec: &WorkflowTemplateSpec) -> PreviewOption {
    let start = spec.start.as_ref();
    PreviewOption {
        value: value.to_owned(),
        label: start.map(|start| start.label.clone()),
        help: start.and_then(|start| start.help.clone()),
        prompt: start.and_then(|start| start.prompt.clone()),
        offered: Some(start.is_some()),
        clashes: capability_clashes(intent, spec),
        ..Default::default()
    }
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
    machine_clashes: &MachineClashes,
) -> Vec<PreviewField> {
    let weights = &drawing.weights;
    let no_accounts = BTreeMap::new();
    let accounts = drawing.accounts.get(&role.role).unwrap_or(&no_accounts);
    let account_pinned = intent.account_pins.iter().any(|(pinned, _)| *pinned == role.role);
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
    harness.capability = Some(role.capability.clone());
    harness.options = weights
        .harnesses
        .keys()
        .map(|name| {
            let mut clashes = Vec::new();
            if let Some(reason) = crate::agent_draw::clash(weights, name, requested_model, requested_surface, &declared_shapes) {
                let against = if requested_model.is_some_and(|model| reason.contains(model)) { "model" } else { "surface" };
                clashes.push(clash_with(against, &role.role, reason));
            }
            if let Some(reason) = accounts.get(name).and_then(|accounts| accounts.refusal.clone()).filter(|_| account_pinned) {
                clashes.push(clash_with("account", &role.role, reason));
            }
            // Refused whatever else is chosen, unless that is by a choice it clashes with.
            let refused =
                clashes.is_empty().then(|| crate::agent_draw::harness_refusal(name, drawing.surface, &declared_shapes, accounts)).flatten();
            if let Some(reason) = machine_clashes.harnesses.get(&(role.capability.clone(), name.clone())).filter(|_| refused.is_none()) {
                clashes.push(PreviewClash { field: "placement".into(), role: None, reason: reason.clone() });
            }
            let never_drawn = crate::agent_draw::harness_never_drawn(weights, name);
            PreviewOption { value: name.clone(), clashes, refused, never_drawn, ..Default::default() }
        })
        .collect();
    if let Some(requested) = requested_harness.filter(|harness| !weights.harnesses.contains_key(*harness)) {
        harness.notes.push(format!("the dispatch weights do not name {requested}: what it runs is not known"));
    }
    let prefix = format!("role `{}`: ", role.role);
    harness.notes.extend(notes.iter().filter_map(|note| note.strip_prefix(&prefix)).map(str::to_owned));

    let mut model = field("model", Some(&role.role), "Model");
    settled(&mut model, "model", requested_model, working.map(|working| &working.models));
    let mut families: BTreeSet<&String> = weights.harnesses.values().flat_map(|harness| harness.models.keys()).collect();
    if let Some((_, row)) = weights.base_row(&role.capability) {
        families.extend(row.keys());
    }
    model.capability = Some(role.capability.clone());
    model.options = families
        .into_iter()
        .map(|family| {
            let clash = requested_harness
                .and_then(|harness| crate::agent_draw::clash(weights, harness, Some(family), None, &declared_shapes))
                .map(|reason| clash_with("harness", &role.role, reason));
            let refused = (clash.is_none() && !account_pinned)
                .then(|| crate::agent_draw::model_refusal(weights, family, drawing.surface, &declared_shapes, accounts))
                .flatten();
            let details = match &refused {
                Some(_) => crate::agent_draw::harnesses_refused(weights, family, drawing.surface, &declared_shapes, accounts),
                None => Vec::new(),
            };
            let never_drawn = crate::agent_draw::model_never_drawn(weights, &role.capability, family);
            let harness = crate::agent_draw::harness_for(weights, family, drawing.surface, &declared_shapes, accounts).map(str::to_owned);
            PreviewOption {
                value: family.clone(),
                clashes: clash.into_iter().collect(),
                refused,
                details,
                never_drawn,
                harness,
                ..Default::default()
            }
        })
        .collect();
    if let Some(requested) = requested_model.filter(|model| !crate::agent_draw::known_model(weights, model)) {
        model.notes.push(format!("the dispatch weights do not name {requested}: which harness runs it is not known"));
    }

    let mut shape = field("shape", Some(&role.role), "Session shape");
    shape.capability = Some(role.capability.clone());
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

fn placement_field(
    intent: &ConvoyStartIntent,
    prepared: Option<&PreparedConvoyAdmission>,
    log: &PreviewLog,
    machines: &BTreeMap<String, Machine>,
    clashes: &MachineClashes,
) -> PreviewField {
    let mut placement = field("placement", None, "Machine");
    placement.options = machines
        .iter()
        .map(|(kind, machine)| {
            let clash = clashes.machines.get(kind);
            PreviewOption {
                value: kind.clone(),
                label: machine_label(machines, machine),
                help: machine.condition.clone().or_else(|| machine.room_unsaid()),
                clashes: clash
                    .iter()
                    .flat_map(|(choices, reason)| {
                        choices.iter().map(|(field, capability)| PreviewClash {
                            field: field.clone(),
                            role: role_of(log, capability),
                            reason: reason.clone(),
                        })
                    })
                    .collect(),
                refused: machine.refused.clone().filter(|_| clash.is_none()),
                machine: machine.name(),
                sandbox: Some(machine.sandbox),
                ..Default::default()
            }
        })
        .collect();
    let decision = prepared.and_then(|prepared| {
        prepared.placement_decision.as_ref().or(prepared.vessel_placements.values().next().map(|(_, decision)| decision))
    });
    if let Some(pinned) = &intent.placement_policy {
        placement.value = Value::String(pinned.clone());
        placement.source = source(SourceKind::Request);
    } else if let Some(decision) = decision {
        placement.value = Value::String(decision.kind.clone());
        let full = |kind: &str| machines.get(kind).is_some_and(Machine::full);
        let others = decision.viable_not_selected.iter().filter(|other| !full(&other.kind)).count();
        placement.source = computed(match others {
            _ if full(&decision.kind) => "no machine that can take it has room now".to_owned(),
            0 if decision.viable_not_selected.is_empty() => "the only machine that can take it".to_owned(),
            0 => "the only machine that can take it and has room".to_owned(),
            others => format!("picked from {} that can take it", others + 1),
        });
    }
    // The chosen machine's word on its room where it is not a yes, and that of those passed over for want of it.
    let chosen = intent.placement_policy.as_ref().or(decision.map(|decision| &decision.kind));
    if let Some(machine) = chosen.and_then(|chosen| machines.get(chosen)) {
        placement.machine = machine.name();
        placement.sandbox = Some(machine.sandbox);
    }
    let told = machines.iter().filter(|(kind, machine)| machine.full() || Some(*kind) == chosen);
    placement.notes.extend(told.filter_map(|(kind, machine)| {
        let label = machine_label(machines, machine).unwrap_or_else(|| kind.clone());
        Some(format!("{label}: {}", machine.room_unsaid()?))
    }));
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
