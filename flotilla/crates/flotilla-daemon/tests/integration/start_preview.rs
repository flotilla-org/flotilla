//! What a start would use, and what it would refuse: workflows describe themselves and their
//! inputs, a start is refused for an input its workflow does not take, and a preview tells what
//! the same start would use, from where, and what it would refuse. Every test drives a real daemon
//! as an operator through the verb route, on virtual time.
use flotilla_daemon_testkit::{daemon::TestDaemon, front_door::invoke_verb};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FEEDER_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND},
    DUMMY_AGENT_ADAPTER,
};
use flotilla_protocol::{commands::CommandValue, CommandAction, ConvoyPreview, SourceKind};
use flotilla_resources::{
    definition_provenance::{
        MATERIALIZED_PROJECT_ANNOTATION, SOURCE_COMMIT_ANNOTATION, SOURCE_ENTRY_PATH_ANNOTATION, SOURCE_REPOSITORY_ANNOTATION,
    },
    dispatch_weights::FLEET_WEIGHTS,
    DispatchWeights, FulfilmentKind, FulfilmentRealisation, Host, HostSpec, InputDefinition, InputType, WorkflowStart, TASK_WORKFLOW,
};
use serde_json::{json, Value};

/// A daemon whose main socket an operator's verbs are sent through.
struct Fleet {
    fleet: TestDaemon,
    socket: std::path::PathBuf,
    _serving: flotilla_daemon_testkit::daemon::MainSocket,
    _directory: tempfile::TempDir,
}

async fn fleet() -> Fleet {
    let fleet = TestDaemon::builder().start().await;
    let directory = tempfile::Builder::new().prefix("fv-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let serving = fleet.serve_socket(&socket);
    Fleet { fleet, socket, _serving: serving, _directory: directory }
}

impl Fleet {
    /// `verb` on the fleet's project with `params`, as an operator: its one outcome.
    async fn on_project(&self, verb: &str, params: Value) -> Value {
        let project = format!("project:{}", catalog::FLEET_PROJECT);
        let (status, answer) = invoke_verb(&self.socket, verb, &project, params).await;
        assert_eq!(status, 200, "{verb}: {answer}");
        answer["outcomes"][0].clone()
    }

    /// The preview of a start in the fleet's project with `params`.
    async fn preview(&self, params: Value) -> ConvoyPreview {
        let outcome = self.on_project("convoy.preview", params).await;
        assert_eq!(outcome["status"], json!("done"), "{outcome}");
        serde_json::from_value(outcome["result"].clone()).expect("a preview")
    }

    /// Weights the fleet's draw for `code` over three families: `fam-a` run by the dummy harness and
    /// claude-code, `fam-b` by the dummy harness and `other`, and `fam-c` by codex alone.
    async fn with_weights(&self) {
        self.weigh(json!({
            DUMMY_AGENT_ADAPTER: { "weight": 1.0, "models": { "fam-a": "a", "fam-b": "b" } },
            "other": { "weight": 1.0, "models": { "fam-b": "b" } },
            "claude-code": { "weight": 1.0, "models": { "fam-a": "opus" } },
            "codex": { "weight": 1.0, "models": { "fam-c": "" } },
        }))
        .await;
    }

    /// Weights the fleet's draw for `code` over `fam-a`, `fam-b` and `fam-c`, run by `harnesses`,
    /// with a login for codex.
    async fn weigh(&self, harnesses: Value) {
        crate::codex_accounts::log_in(&self.fleet, &["codex-a"]).await;
        let weights = serde_json::from_value(json!({
            "models": { "code": { "fam-a": 1.0, "fam-b": 1.0, "fam-c": 1.0 } },
            "harnesses": harnesses,
        }))
        .expect("weights");
        self.fleet.apply::<DispatchWeights>(FLEET_WEIGHTS, weights).await;
    }

    /// Gives the fleet's project its own `build` workflow, as its operational entries do: offered as
    /// "Build it", with a required choice of target platform.
    async fn with_build_workflow(&self) {
        let mut workflow = flotilla_resources::single_agent_workflow_spec();
        workflow.start = Some(WorkflowStart {
            label: "Build it".into(),
            help: Some("One agent builds the target".into()),
            prompt: Some("What should be built?".into()),
        });
        workflow.inputs = vec![InputDefinition {
            name: "target".into(),
            label: Some("Target platform".into()),
            description: Some("Which build to change".into()),
            input_type: InputType::Choice,
            options: vec!["macos".into(), "linux".into()],
            ..Default::default()
        }];
        let document = json!({
            "apiVersion": "flotilla.work/v1",
            "kind": "WorkflowTemplate",
            "metadata": {
                "name": format!("{}--build", catalog::FLEET_PROJECT),
                "namespace": "flotilla",
                "annotations": {
                    MATERIALIZED_PROJECT_ANNOTATION: catalog::FLEET_PROJECT,
                    SOURCE_REPOSITORY_ANNOTATION: catalog::DUMMY_REPOSITORY,
                    SOURCE_COMMIT_ANNOTATION: "0000000000000000000000000000000000000000",
                    SOURCE_ENTRY_PATH_ANNOTATION: ".flotilla/workflows/build.yaml",
                },
            },
            "spec": workflow,
        });
        let applied = self.fleet.execute(CommandAction::ResourceApply { namespace: "flotilla".into(), document }).await;
        assert!(matches!(applied, CommandValue::ResourceObject(_)), "the project's workflow: {applied:?}");
    }
}

fn start_params(inputs: Option<Value>) -> Value {
    let mut params = json!({
        "brief": "Make the build reproducible.",
        "workflow": "build",
        "agent": flotilla_dummy_fleet::DUMMY_AGENT_ADAPTER,
        "placement": DUMMY_FULFILMENT_KIND,
    });
    if let Some(inputs) = inputs {
        params["intent"] = json!({ "inputs": inputs });
    }
    params
}

// Behaviour: a start that leaves out a required input, or gives a choice input a value it does not
// offer, is refused at once with the input named, and admits nothing; with a value it offers, it
// is admitted with that input.
#[tokio::test(start_paused = true)]
async fn a_start_is_refused_for_an_input_its_workflow_does_not_take() {
    let fleet = fleet().await;
    fleet.with_build_workflow().await;

    for (inputs, expected) in
        [(None, "input `target`: this workflow needs it"), (Some(json!([["target", "windows"]])), "`windows` is not one of macos, linux")]
    {
        let outcome = fleet.on_project("convoy.start", start_params(inputs)).await;
        assert_eq!(outcome["status"], json!("refused"), "{outcome}");
        assert!(outcome["reason"].as_str().unwrap_or_default().contains(expected), "{outcome}");
    }
    assert!(fleet.fleet.convoys().is_empty(), "nothing is admitted for a refused start");

    let outcome = fleet.on_project("convoy.start", start_params(Some(json!([["target", "linux"]])))).await;
    assert_eq!(outcome["status"], json!("done"), "{outcome}");
    let [convoy] = fleet.fleet.convoys().try_into().expect("one convoy");
    assert_eq!(
        convoy.launch.admission.as_ref().expect("started").inputs.get("target").map(|value| format!("{value:?}")),
        Some(format!("{:?}", flotilla_resources::InputValue::String("linux".into())))
    );
}

fn field<'a>(preview: &'a ConvoyPreview, name: &str) -> &'a flotilla_protocol::PreviewField {
    preview.fields.iter().find(|field| field.name == name).unwrap_or_else(|| panic!("no field {name}: {preview:?}"))
}

fn task(agent: Option<&str>) -> Value {
    let mut params = json!({ "brief": "Find where X is decided.", "workflow": TASK_WORKFLOW, "placement": DUMMY_FULFILMENT_KIND });
    if let Some(agent) = agent {
        params["agent"] = json!(agent);
    }
    params
}

// Behaviour: a preview and the start that follows it agree on the workflow, the placement and that
// nothing is refused, and the model and harness the start draws are among the odds the preview
// gave.
#[tokio::test(start_paused = true)]
async fn a_preview_and_the_start_after_it_agree() {
    let fleet = fleet().await;
    // Only the dummy harness runs here, so every family the start may draw it can place.
    fleet.weigh(json!({ DUMMY_AGENT_ADAPTER: { "weight": 1.0, "models": { "fam-a": "a", "fam-b": "b" } } })).await;
    let preview = fleet.preview(task(None)).await;
    assert!(preview.ready, "{preview:?}");

    let outcome = fleet.on_project("convoy.start", task(None)).await;
    assert_eq!(outcome["status"], json!("done"), "{outcome}");
    let [convoy] = fleet.fleet.convoys().try_into().expect("one convoy");
    assert_eq!(field(&preview, "workflow").value, json!(convoy.launch.workflow_ref));
    assert_eq!(
        field(&preview, "placement").value,
        json!(convoy.launch.admission.as_ref().expect("started").placement_policy.clone().expect("placement"))
    );
    let cascade = convoy.workflow().cascade.as_ref().expect("cascade");
    for (name, setting) in [("model", "roles.worker.model"), ("harness", "roles.worker.agent")] {
        let drawn = &cascade.settings.get(setting).expect(setting).value;
        let odds = &field(&preview, name).odds;
        assert!(odds.iter().any(|odds| &odds.value == drawn), "{name} {drawn} is among {odds:?}");
    }
}

// Behaviour: a preview reads no forge and writes nothing: one continuing a pull request the forge
// does not hold answers, saying it did not read it, where the start is refused.
#[tokio::test(start_paused = true)]
async fn a_harness_the_draw_may_settle_on_is_judged_where_it_would_run() {
    let fleet = fleet().await;
    // The dummy harness is likelier, but a start may draw codex, which no machine here runs.
    fleet
        .weigh(json!({
            DUMMY_AGENT_ADAPTER: { "weight": 3.0, "models": { "fam-a": "a" } },
            "codex": { "weight": 1.0, "models": { "fam-a": "x" } },
        }))
        .await;
    let preview = fleet.preview(task(None)).await;
    assert!(!preview.ready, "{preview:?}");
    let [refusal] = preview.refusals.as_slice() else { panic!("one refusal: {preview:?}") };
    assert_eq!((refusal.field.as_deref(), refusal.role.as_deref()), (Some("harness"), Some("worker")), "{refusal:?}");
    assert!(refusal.reason.starts_with("if `codex` is drawn (25%): ") && refusal.reason.contains("harness:codex"), "{refusal:?}");
    let summary = refusal.summary.as_deref().expect("a summary");
    assert!(summary.starts_with("If codex is drawn (25%), ") && summary.ends_with(" lacks codex 0.160.0 or newer"), "{refusal:?}");
}

#[tokio::test(start_paused = true)]
async fn a_preview_writes_nothing_and_reads_no_forge() {
    let fleet = fleet().await;
    let mut params = task(Some(DUMMY_AGENT_ADAPTER));
    params["intent"] = json!({ "change_request": "999" });
    let before = fleet.fleet.counts();

    let preview = fleet.preview(params.clone()).await;
    assert!(preview.ready, "{preview:?}");
    assert!(preview.unchecked.iter().any(|unchecked| unchecked.contains("pull request")), "{:?}", preview.unchecked);
    assert!(fleet.fleet.convoys().is_empty() && fleet.fleet.rows("vessels", "").await.is_empty());
    assert_eq!(format!("{:?}", fleet.fleet.counts()), format!("{before:?}"));

    let outcome = fleet.on_project("convoy.start", params).await;
    assert_eq!(outcome["status"], json!("refused"), "the start reads the forge: {outcome}");
}

// Behaviour: with claude-code chosen, a family only codex runs is still offered, with the reason it
// clashes; with nothing chosen, no option clashes.
#[tokio::test(start_paused = true)]
async fn a_clash_is_judged_against_what_the_request_chose() {
    let fleet = fleet().await;
    fleet.with_weights().await;

    let chosen = fleet.preview(task(Some("claude-code"))).await;
    let codex_only = field(&chosen, "model").options.iter().find(|option| option.value == "fam-c").expect("fam-c is offered");
    assert_eq!(codex_only.clashes.iter().map(|clash| clash.reason.as_str()).collect::<Vec<_>>(), ["claude-code does not run fam-c"]);

    let mut unplaced = task(None);
    unplaced.as_object_mut().expect("params").remove("placement");
    let open = fleet.preview(unplaced).await;
    let clashes: Vec<_> = open.fields.iter().flat_map(|field| &field.options).flat_map(|option| &option.clashes).collect();
    assert!(clashes.is_empty(), "{clashes:?}");
}

// Behaviour: a model chosen alone leaves the harness drawn among the harnesses that run it.
#[tokio::test(start_paused = true)]
async fn a_model_chosen_alone_narrows_the_harness_draw() {
    let fleet = fleet().await;
    fleet.with_weights().await;
    let preview = fleet.preview(task(Some(":fam-a"))).await;
    assert!(preview.ready, "{preview:?}");
    let model = field(&preview, "model");
    assert_eq!((&model.value, model.source.kind), (&json!("fam-a"), SourceKind::Request));
    let harness = field(&preview, "harness");
    assert_eq!(harness.source.kind, SourceKind::Draw);
    let drawn: Vec<&str> = harness.odds.iter().map(|odds| odds.value.as_str()).collect();
    assert!(!drawn.is_empty() && drawn.iter().all(|name| ["claude-code", DUMMY_AGENT_ADAPTER].contains(name)), "{harness:?}");
}

// Behaviour: each model says which harness goes with it, the likeliest drawn of those that run it,
// whichever harness is chosen; one that no harness runs says none.
#[tokio::test(start_paused = true)]
async fn each_model_says_the_harness_that_goes_with_it() {
    let fleet = fleet().await;
    fleet
        .weigh(json!({
            "codex": { "weight": 1.0, "models": { "fam-a": "", "fam-c": "" } },
            DUMMY_AGENT_ADAPTER: { "weight": 3.0, "models": { "fam-a": "a" } },
        }))
        .await;
    for chosen in [None, Some("codex")] {
        let mut unplaced = task(chosen);
        unplaced.as_object_mut().expect("params").remove("placement");
        let preview = fleet.preview(unplaced).await;
        let model = field(&preview, "model");
        let goes = ["fam-a", "fam-b", "fam-c"].map(|name| option(model, name).harness.clone());
        assert_eq!(goes, [Some(DUMMY_AGENT_ADAPTER.to_owned()), None, Some("codex".to_owned())], "{model:?}");
    }
}

// Behaviour: a model whose harnesses can't be used gives, beside its refusal, each of them and why it
// can't; one that can be run gives nothing.
#[tokio::test(start_paused = true)]
async fn a_model_no_harness_can_run_says_why_each_cannot() {
    let fleet = fleet().await;
    fleet
        .weigh(json!({
            DUMMY_AGENT_ADAPTER: { "weight": 1.0, "models": { "fam-a": "" } },
            "terminal-only": { "weight": 1.0, "models": { "fam-z": "z" } },
        }))
        .await;
    let mut wanted = task(None);
    wanted["surface"] = json!("agent-view");
    let preview = fleet.preview(wanted).await;
    let models = field(&preview, "model");
    let (runs, none) = (option(models, "fam-a"), option(models, "fam-z"));
    assert_eq!((&runs.refused, runs.details.is_empty()), (&None, true), "{runs:?}");
    assert!(none.refused.is_some(), "{none:?}");
    assert_eq!(none.details, ["terminal-only: no shape it declares runs in the agent-view surface"]);
}

// Behaviour: a project's workflow with a start block and a choice input is offered with its label
// and help, and its input with its label and options; the preview of a start that leaves the input
// out refuses it, naming the input.
#[tokio::test(start_paused = true)]
async fn a_project_workflow_describes_itself_and_its_inputs() {
    let fleet = fleet().await;
    fleet.with_build_workflow().await;
    let preview = fleet.preview(start_params(None)).await;

    let build = field(&preview, "workflow").options.iter().find(|option| option.value == "build").expect("build is offered");
    assert_eq!((build.label.as_deref(), build.help.as_deref()), (Some("Build it"), Some("One agent builds the target")));
    let target = field(&preview, "inputs.target");
    let options: Vec<&str> = target.options.iter().map(|option| option.value.as_str()).collect();
    assert_eq!((target.label.as_str(), options, target.required), ("Target platform", vec!["macos", "linux"], Some(true)));
    assert!(!preview.ready);
    assert_eq!(
        preview.refusals.iter().map(|refusal| (refusal.field.as_deref(), refusal.reason.as_str())).collect::<Vec<_>>(),
        [(Some("inputs.target"), "input `target`: this workflow needs it")]
    );
}

// Behaviour: a start that names no workflow takes the project's default, and its preview says the
// project chose it and offers it, whichever workflow is chosen instead.
#[tokio::test(start_paused = true)]
async fn a_start_naming_no_workflow_takes_the_projects_default() {
    let fleet = fleet().await;
    let params = json!({ "brief": "Find where X is decided.", "placement": DUMMY_FULFILMENT_KIND });
    let preview = fleet.preview(params.clone()).await;
    let workflow = field(&preview, "workflow");
    let default = catalog::CrewMix::Coder.workflow_name();
    assert_eq!((&workflow.value, workflow.source.kind), (&json!(default), SourceKind::Project), "{workflow:?}");
    let other = fleet.preview(task(None)).await;
    for workflow in [workflow, field(&other, "workflow")] {
        assert_eq!(workflow.options.iter().filter(|option| option.value == default).count(), 1, "{workflow:?}");
    }

    let outcome = fleet.on_project("convoy.start", params).await;
    assert_eq!(outcome["status"], json!("done"), "{outcome}");
    let [convoy] = fleet.fleet.convoys().try_into().expect("one convoy");
    assert_eq!(convoy.launch.workflow_ref.as_deref(), Some(default));
}

// Behaviour: a harness chosen with a model it does not run refuses the start, and the preview
// refuses it for the same reason.
#[tokio::test(start_paused = true)]
async fn a_harness_and_a_model_that_clash_refuse_the_start() {
    let fleet = fleet().await;
    fleet.with_weights().await;
    let params = task(Some(&format!("{DUMMY_AGENT_ADAPTER}:fam-c")));
    let preview = fleet.preview(params.clone()).await;
    let reasons: Vec<&str> = preview.refusals.iter().map(|refusal| refusal.reason.as_str()).collect();
    let expected = format!("role `worker`: {DUMMY_AGENT_ADAPTER} does not run fam-c");
    assert_eq!(reasons, [expected.as_str()]);

    let outcome = fleet.on_project("convoy.start", params).await;
    assert_eq!(outcome["status"], json!("refused"), "{outcome}");
    assert!(outcome["reason"].as_str().unwrap_or_default().contains(&expected), "{outcome}");
    assert!(fleet.fleet.convoys().is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_account_pin_for_a_role_with_no_account_need_refuses_the_start() {
    let fleet = fleet().await;
    let mut params = task(Some(DUMMY_AGENT_ADAPTER));
    params["account"] = json!("reviewer=acct-a");
    let preview = fleet.preview(params.clone()).await;
    let expected = "account pin names role `reviewer`, which has no account requirement in this workflow";
    let refusals: Vec<(Option<&str>, &str)> =
        preview.refusals.iter().map(|refusal| (refusal.field.as_deref(), refusal.reason.as_str())).collect();
    assert_eq!(refusals, [(Some("account"), expected)], "{preview:?}");

    let outcome = fleet.on_project("convoy.start", params).await;
    assert_eq!(outcome["status"], json!("refused"), "{outcome}");
    assert!(outcome["reason"].as_str().unwrap_or_default().contains(expected), "{outcome}");
}

fn option<'a>(field: &'a flotilla_protocol::PreviewField, value: &str) -> &'a flotilla_protocol::PreviewOption {
    field.options.iter().find(|option| option.value == value).unwrap_or_else(|| panic!("no option {value}: {field:?}"))
}

fn against(option: &flotilla_protocol::PreviewOption) -> Vec<&str> {
    option.clashes.iter().map(|clash| clash.field.as_str()).collect()
}

// Behaviour: a preview that names no project tells of a start in the fleet's own, says the fleet
// chose it, and offers every project by the name people know it by.
#[tokio::test(start_paused = true)]
async fn a_preview_naming_no_project_takes_the_fleets_own() {
    let fleet = fleet().await;
    let intent = flotilla_protocol::ConvoyStartIntent::builder().project_ref(String::new()).build();
    let previewed = fleet.fleet.execute(CommandAction::ConvoyPreview { intent: Box::new(intent) }).await;
    let CommandValue::ConvoyPreviewed { preview } = previewed else { panic!("{previewed:?}") };
    let preview: ConvoyPreview = serde_json::from_value(preview).expect("a preview");
    let project = field(&preview, "project");
    assert_eq!((&project.value, project.source.kind), (&json!(catalog::FLEET_PROJECT), SourceKind::Fleet), "{project:?}");
    assert_eq!(option(project, catalog::FLEET_PROJECT).label.as_deref(), Some("Fleet"));
    assert!(preview.fields.iter().any(|field| field.name == "workflow" && !field.options.is_empty()), "{preview:?}");
}

// Behaviour: a machine that does not run the chosen harness says the harness is why; with that
// machine chosen instead, the harness says the machine is.
#[tokio::test(start_paused = true)]
async fn a_harness_and_a_machine_that_clash_each_say_so() {
    let fleet = fleet().await;
    fleet.with_weights().await;
    let mut unplaced = task(Some("codex"));
    unplaced.as_object_mut().expect("params").remove("placement");

    let preview = fleet.preview(unplaced.clone()).await;
    let placement = field(&preview, "placement");
    let machine = option(placement, DUMMY_FULFILMENT_KIND);
    assert_eq!((against(machine), &machine.refused), (vec!["harness"], &None), "{machine:?}");
    let taken = placement.value.as_str().expect("a machine takes it");
    assert!(against(option(placement, taken)).is_empty(), "{placement:?}");

    let preview = fleet.preview(task(Some(DUMMY_AGENT_ADAPTER))).await;
    assert!(preview.ready, "{preview:?}");
    let harnesses = field(&preview, "harness");
    assert_eq!(against(option(harnesses, "codex")), ["placement"], "{harnesses:?}");
    assert!(against(option(harnesses, DUMMY_AGENT_ADAPTER)).is_empty(), "{harnesses:?}");
}

// Behaviour: a harness no machine runs refuses the start as the harness's refusal, in one line that
// names what is missing with each machine's reason beside it, and the machines are still offered.
#[tokio::test(start_paused = true)]
async fn a_harness_no_machine_runs_is_what_is_refused() {
    let fleet = fleet().await;
    fleet.with_weights().await;
    let delete = CommandAction::ResourceDelete {
        namespace: "flotilla".into(),
        kind: "FulfilmentKind".into(),
        name: DUMMY_CLOUD_FULFILMENT_KIND.into(),
        replica_origin: None,
    };
    fleet.fleet.execute(delete).await;
    let mut unplaced = task(Some("codex"));
    unplaced.as_object_mut().expect("params").remove("placement");

    let preview = fleet.preview(unplaced).await;
    let [refusal] = preview.refusals.as_slice() else { panic!("one refusal: {preview:?}") };
    assert_eq!((refusal.field.as_deref(), refusal.role.as_deref()), (Some("harness"), Some("worker")), "{refusal:?}");
    let placement = field(&preview, "placement");
    assert_eq!(refusal.summary.as_deref(), Some("No machine here has codex 0.160.0 or newer"), "{refusal:?}");
    let line = |option: &flotilla_protocol::PreviewOption| {
        let reason = option.refused.as_ref().or(option.clashes.first().map(|clash| &clash.reason)).expect("a reason");
        format!("{}: {reason}", option.label.as_deref().expect("a machine's name"))
    };
    let lines: Vec<String> = placement.options.iter().map(line).collect();
    assert_eq!(refusal.details, lines);
    assert_eq!(against(option(placement, DUMMY_FULFILMENT_KIND)), ["harness"]);
}

// Behaviour: a machine that cannot take the workflow is offered with why, clashing with nothing the
// request could change; pinned, it refuses the start as the machine's own refusal.
#[tokio::test(start_paused = true)]
async fn a_machine_that_cannot_take_the_workflow_says_why() {
    let fleet = fleet().await;
    let mut kind = fleet.fleet.get::<FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("the fleet's kind").spec;
    kind.grants.clear();
    fleet.fleet.apply::<FulfilmentKind>("bare", kind).await;
    let params = json!({ "brief": "Find where X is decided.", "placement": "bare" });

    let preview = fleet.preview(params).await;
    let machine = option(field(&preview, "placement"), "bare");
    let refused = machine.refused.as_deref().expect("a reason");
    assert!(refused.contains("network:scoped") && machine.clashes.is_empty(), "{machine:?}");
    let [refusal] = preview.refusals.as_slice() else { panic!("one refusal: {preview:?}") };
    assert!(refusal.field.as_deref() == Some("placement") && refusal.reason.ends_with(refused), "{refusal:?}");
    assert!(refusal.summary.as_deref().is_some_and(|summary| summary.ends_with(" lacks scoped network access")), "{refusal:?}");
    assert_eq!(refusal.details, [refused]);
    assert_eq!(option(field(&preview, "placement"), DUMMY_FULFILMENT_KIND).refused, None);
}

// Behaviour: a machine that offers more than the work needs is taken only with a reason, which the
// preview asks for, and then is.
#[tokio::test(start_paused = true)]
async fn a_machine_beyond_the_need_asks_for_a_reason() {
    let fleet = fleet().await;
    let mut params = json!({ "brief": "Find where X is decided.", "placement": DUMMY_FEEDER_FULFILMENT_KIND });

    let preview = fleet.preview(params.clone()).await;
    let [refusal] = preview.refusals.as_slice() else { panic!("one refusal: {preview:?}") };
    assert_eq!(refusal.field.as_deref(), Some("escalation_reason"), "{refusal:?}");
    assert_eq!(field(&preview, "escalation_reason").required, Some(true));

    params["intent"] = json!({ "escalation_reason": "its feeder is what this tries" });
    let preview = fleet.preview(params).await;
    assert!(preview.ready, "{preview:?}");
}

// Behaviour: what the weights never draw, a model or a harness, is offered as never drawn and not as
// refused: a start that chooses it is ready, and runs it.
#[tokio::test(start_paused = true)]
async fn a_start_may_choose_what_the_weights_never_draw() {
    for (model, harness) in [(0.0, 1.0), (1.0, 0.0)] {
        let fleet = fleet().await;
        let weights = json!({
            "models": { "code": { "fam-a": 1.0, "fam-b": model } },
            "harnesses": {
                DUMMY_AGENT_ADAPTER: { "weight": harness, "models": { "fam-b": "b" } },
                "codex": { "weight": 1.0, "models": { "fam-a": "a" } },
            },
        });
        fleet.fleet.apply::<DispatchWeights>(FLEET_WEIGHTS, serde_json::from_value(weights).expect("weights")).await;
        let chosen = task(Some(&format!("{DUMMY_AGENT_ADAPTER}:fam-b")));
        let preview = fleet.preview(chosen.clone()).await;
        assert!(preview.ready, "{preview:?}");
        let (fam_b, fam_a) = (option(field(&preview, "model"), "fam-b"), option(field(&preview, "model"), "fam-a"));
        assert!(fam_b.refused.is_none() && fam_b.never_drawn.is_some() && fam_a.never_drawn.is_none(), "{preview:?}");
        let dummy = option(field(&preview, "harness"), DUMMY_AGENT_ADAPTER);
        assert_eq!((&dummy.refused, dummy.never_drawn.is_some()), (&None, harness == 0.0), "{dummy:?}");

        let outcome = fleet.on_project("convoy.start", chosen).await;
        assert_eq!(outcome["status"], json!("done"), "{outcome}");
        let [convoy] = fleet.fleet.convoys().try_into().expect("one convoy");
        let cascade = convoy.workflow().cascade.as_ref().expect("cascade");
        assert_eq!(cascade.settings["roles.worker.model"].value, "fam-b");
        assert_eq!(cascade.settings["roles.worker.agent"].value, DUMMY_AGENT_ADAPTER);
    }
}

// Behaviour: a model no draw settles on, chosen with no harness, is refused with the harnesses that
// would run it.
#[tokio::test(start_paused = true)]
async fn a_model_never_drawn_and_chosen_alone_asks_for_its_harness() {
    let fleet = fleet().await;
    fleet
        .weigh(json!({
            DUMMY_AGENT_ADAPTER: { "weight": 1.0, "models": { "fam-a": "a", "fam-z": "z" } },
            "codex": { "weight": 1.0, "models": { "fam-a": "x" } },
        }))
        .await;
    let preview = fleet.preview(task(Some(":fam-z"))).await;
    let [refusal] = preview.refusals.as_slice() else { panic!("one refusal: {preview:?}") };
    assert_eq!((refusal.field.as_deref(), refusal.role.as_deref()), (Some("model"), Some("worker")), "{refusal:?}");
    let expected = format!("fam-z is never drawn: choose its harness too ({DUMMY_AGENT_ADAPTER})");
    assert_eq!(refusal.summary.as_deref(), Some(expected.as_str()));
}

// Behaviour: a machine whose host is declared single-tenant is offered as a dedicated box.
#[tokio::test(start_paused = true)]
async fn a_single_tenant_machine_is_called_a_dedicated_box() {
    let fleet = fleet().await;
    let label = |preview: &ConvoyPreview| option(field(preview, "placement"), DUMMY_FULFILMENT_KIND).label.clone().expect("a label");
    let shared = label(&fleet.preview(task(Some(DUMMY_AGENT_ADAPTER))).await);
    assert!(!shared.contains("dedicated box"), "{shared}");

    let [host] = fleet.fleet.list::<Host>().await.try_into().expect("one host");
    fleet.fleet.apply::<Host>(&host.metadata.name, HostSpec { single_tenant: true, ..host.spec }).await;
    let dedicated = label(&fleet.preview(task(Some(DUMMY_AGENT_ADAPTER))).await);
    assert_eq!(dedicated, shared.replace(')', ", dedicated box)"));
}

// Behaviour: each machine offered, and the one picked, is given by its own name and by whether the
// work runs in a sandbox there, apart from the label that tells its host's ways apart.
#[tokio::test(start_paused = true)]
async fn a_placement_says_its_machine_and_whether_it_is_a_sandbox() {
    let fleet = fleet().await;
    let [host] = fleet.fleet.list::<Host>().await.try_into().expect("one host");
    let mut kind = fleet.fleet.get::<FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("the fleet's kind").spec;
    kind.realisation = FulfilmentRealisation::HostDirect;
    fleet.fleet.apply::<FulfilmentKind>("bare", kind).await;
    let name = Some(host.spec.display_name.as_str());

    let preview = fleet.preview(task(Some(DUMMY_AGENT_ADAPTER))).await;
    let placement = field(&preview, "placement");
    let picked = option(placement, placement.value.as_str().expect("a machine"));
    assert_eq!((placement.machine.as_deref(), placement.sandbox), (name, picked.sandbox), "{placement:?}");
    for (kind, sandbox) in [(DUMMY_FULFILMENT_KIND, true), ("bare", false)] {
        let offered = option(placement, kind);
        assert_eq!((offered.machine.as_deref(), offered.sandbox), (name, Some(sandbox)), "{offered:?}");
        assert_ne!(offered.label.as_deref(), name, "the label says which of the host's ways it is");
        let preview = fleet.preview(json!({ "brief": "Find where X is decided.", "placement": kind })).await;
        let pinned = field(&preview, "placement");
        assert_eq!((pinned.machine.as_deref(), pinned.sandbox), (name, Some(sandbox)), "{pinned:?}");
    }
}
