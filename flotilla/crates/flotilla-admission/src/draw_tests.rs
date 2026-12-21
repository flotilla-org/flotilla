//! The weighted model and harness draw (#4783), through admission's public path with a fixed seed:
//! a convoy started without `--agent` is admitted with each role's model and harness drawn from
//! the fleet's dispatch weights and recorded as `sampled` with its probability and the weights'
//! version.

use std::collections::BTreeMap;
use std::sync::Arc;

use flotilla_protocol::{AgentOverride, ConvoyStartIntent};
use flotilla_resources::{
    dispatch_weights::FLEET_WEIGHTS, CrewSource, CrewSpec, DispatchSurface, DispatchWeights, DispatchWeightsSpec, FeatureSource,
    HarnessWeights, InputMeta, PrincipalRef, Project, ProjectRepositorySpec, ProjectSpec, Repository, RepositorySpec, ResolvedSetting,
    Selector, VesselRequirement, Weight, WorkflowTemplate, WorkflowTemplateSpec,
};

use crate::convoy_admission::{handler_contract_fixture, register_host_direct_kind_with, HandlerContractFixture, PreparedConvoyAdmission};
use crate::random::SeededRandom;

/// Weights for `code` over two models: `cheap` (base 1) on codex and `strong` (base 3) on both
/// harnesses (codex weighing 1, dummy 3), with the `ui` feature zeroing `strong`, and `plain` (base 4) run only by a harness
/// whose connector declares no shape but the terminal.
fn weights() -> DispatchWeightsSpec {
    let row = |entries: &[(&str, f64)]| entries.iter().map(|(name, weight)| ((*name).to_owned(), Weight(*weight))).collect();
    let harness = |weight: f64, models: &[(&str, &str)]| HarnessWeights {
        weight: Weight(weight),
        models: models.iter().map(|(model, spelling)| ((*model).to_owned(), (*spelling).to_owned())).collect(),
    };
    DispatchWeightsSpec {
        models: BTreeMap::from([
            ("code".to_owned(), row(&[("cheap", 1.0), ("strong", 3.0)])),
            ("review".to_owned(), row(&[("plain", 4.0), ("strong", 1.0)])),
        ]),
        features: BTreeMap::from([("ui".to_owned(), row(&[("strong", 0.0)]))]),
        harnesses: BTreeMap::from([
            ("codex".to_owned(), harness(1.0, &[("cheap", ""), ("strong", "gpt-strong")])),
            ("dummy".to_owned(), harness(3.0, &[("strong", "dummy-strong")])),
            ("terminal-only".to_owned(), harness(1.0, &[("plain", "plain")])),
        ]),
        surface_default: Default::default(),
    }
}

async fn fixture(weights: Option<DispatchWeightsSpec>, capability: &str) -> HandlerContractFixture {
    fixture_with(weights, Selector::for_capability(capability), None).await
}

/// A fixture whose workflow's one agent role selects with `selector`, drawn for the workflow's own
/// `surface` when it names one.
async fn fixture_with(
    weights: Option<DispatchWeightsSpec>,
    selector: Selector,
    surface: Option<DispatchSurface>,
) -> HandlerContractFixture {
    let fixture = handler_contract_fixture().await;
    flotilla_engine_messages_testkit::designate_fleet(fixture.engine.reads(), "flotilla").await;
    // A host whose crews can run every harness the weights name, at any version admission asks.
    let grants = [flotilla_resources::FulfilmentGrant("tool:fearnought".into())].into();
    register_host_direct_kind_with(&fixture.engine.engine, "host", grants, |status| {
        let harnesses = ["codex", "dummy", "terminal-only"];
        status.capabilities.insert(flotilla_resources::AGENT_ADAPTERS_CAPABILITY.into(), serde_json::json!(harnesses));
        let observed = flotilla_resources::FulfilmentFacts {
            harnesses: harnesses
                .iter()
                .map(|name| ((*name).to_owned(), flotilla_resources::HarnessFacts { version: "999.0.0".into(), models: BTreeMap::new() }))
                .collect(),
            toolchains: BTreeMap::new(),
            gui_session_logged_in: false,
            free_vessel_slots: None,
            crew_pool_missing: None,
            image: None,
            image_present: None,
            observed_at: flotilla_resources::clock::now(),
        };
        status.fulfilment_facts.insert("host-direct-host".into(), observed);
    })
    .await;
    let reads = fixture.engine.reads();
    let repository = RepositorySpec::remote("https://example.com/owner/repo").expect("remote identity");
    let key = repository.key();
    reads
        .listed::<Repository>()
        .create("flotilla", &InputMeta::builder().name(key.to_string()).build(), repository)
        .await
        .expect("repository");
    let agent = CrewSource::Agent { selector, prompt: Some("work".into()), brief_template: None };
    let workflow = WorkflowTemplateSpec::builder()
        .maybe_surface(surface)
        .vessels(vec![VesselRequirement::builder()
            .name("work".into())
            .crew(vec![CrewSpec::builder().role("coder".into()).source(agent).build()])
            .build()])
        .build();
    reads
        .listed::<WorkflowTemplate>()
        .create("flotilla", &InputMeta::builder().name("work".into()).build(), workflow)
        .await
        .expect("workflow");
    let project = ProjectSpec::builder()
        .display_name("Project".into())
        .default_workflow_ref("work".into())
        .repositories(vec![ProjectRepositorySpec::builder().repo(key).default_branch("main".into()).build()])
        .build();
    reads.listed::<Project>().create("flotilla", &InputMeta::builder().name("project".into()).build(), project).await.expect("project");
    if let Some(weights) = weights {
        reads
            .listed::<DispatchWeights>()
            .create("flotilla", &InputMeta::builder().name(FLEET_WEIGHTS.into()).build(), weights)
            .await
            .expect("weights");
    }
    fixture
}

fn intent(features: &[&str], surface: Option<&str>) -> ConvoyStartIntent {
    ConvoyStartIntent::builder()
        .project_ref("project".into())
        .name("drawn".into())
        .branch("drawn".into())
        .features(features.iter().map(|feature| (*feature).to_owned()).collect())
        .maybe_surface(surface.map(String::from))
        .build()
}

async fn admit(fixture: &HandlerContractFixture, seed: u64, intent: &ConvoyStartIntent) -> Result<PreparedConvoyAdmission, String> {
    fixture.owner.set_account_random(Arc::new(SeededRandom::new(seed)));
    fixture.owner.prepare_convoy_admission("flotilla", intent, &PrincipalRef::implicit_for_namespace("flotilla")).await
}

fn setting(prepared: &PreparedConvoyAdmission, field: &str) -> Option<ResolvedSetting> {
    prepared.workflow.cascade.as_ref().and_then(|cascade| cascade.settings.get(&format!("roles.coder.{field}")).cloned())
}

fn selector(prepared: &PreparedConvoyAdmission) -> Selector {
    match &prepared.workflow.vessels[0].crew[0].source {
        CrewSource::Agent { selector, .. } => selector.clone(),
        CrewSource::Tool { .. } => unreachable!("an agent role"),
    }
}

fn p(setting: &Option<ResolvedSetting>) -> f64 {
    setting.as_ref().and_then(|setting| setting.probability).expect("a drawn setting carries its probability").0
}

// Without `--agent`, the model is drawn from the base row normalised and the harness among those
// running it by weight, each recorded as `sampled` with its p and the weights' version; the
// selector carries the harness's spelling of the model.
#[tokio::test(start_paused = true)]
async fn a_convoy_without_agent_gets_a_model_and_harness_drawn_and_recorded() {
    let fixture = fixture(Some(weights()), "code").await;
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0..24 {
        let prepared = admit(&fixture, seed, &intent(&[], None)).await.expect("admitted");
        let (model, agent, shape) = (setting(&prepared, "model"), setting(&prepared, "agent"), setting(&prepared, "shape"));
        for drawn in [&model, &agent, &shape] {
            let drawn = drawn.as_ref().expect("drawn");
            assert_eq!(drawn.layer, "sampled");
            assert!(drawn.weights_version.as_deref().is_some_and(|version| version.starts_with("fleet@")), "{drawn:?}");
        }
        let (model, agent) = (model.expect("model"), agent.expect("agent"));
        let expected = match (model.value.as_str(), agent.value.as_str()) {
            ("cheap", "codex") => (0.25, 1.0, None),
            ("strong", "codex") => (0.75, 0.25, Some("gpt-strong")),
            ("strong", "dummy") => (0.75, 0.75, Some("dummy-strong")),
            other => panic!("not in the weights: {other:?}"),
        };
        assert_eq!((p(&Some(model.clone())), p(&Some(agent.clone()))), (expected.0, expected.1));
        let chosen = selector(&prepared);
        assert_eq!((chosen.adapter.as_deref(), chosen.model.as_deref()), (Some(agent.value.as_str()), expected.2));
        // The default surface is the terminal: the harness's terminal shape.
        assert_eq!(chosen.shape.as_deref(), Some("tui"));
        seen.insert((model.value, agent.value));
    }
    // Over the seeds every pairing the weights allow is drawn.
    assert_eq!(seen.len(), 3, "{seen:?}");
}

// A feature multiplying a model by 0 excludes it, whether a label or the dispatcher names the
// feature; the convoy records its features with their source.
#[tokio::test(start_paused = true)]
async fn a_feature_multiplier_of_zero_excludes_its_model() {
    let fixture = fixture(Some(weights()), "code").await;
    for seed in 0..16 {
        let prepared = admit(&fixture, seed, &intent(&["ui"], None)).await.expect("admitted");
        let model = setting(&prepared, "model").expect("drawn");
        assert_eq!((model.value.as_str(), p(&Some(model.clone()))), ("cheap", 1.0));
        assert_eq!(
            prepared.spec.features,
            vec![flotilla_resources::ConvoyFeature { name: "ui".into(), source: FeatureSource::Dispatcher }]
        );
    }
}

// `--surface agent-view` never yields the terminal shape, and a model no harness runs there is
// never drawn; the `dispatch.draw` span says why, with the seed.
#[tokio::test(start_paused = true)]
async fn agent_view_never_yields_tui_and_drops_a_model_with_no_harness_left() {
    let fixture = fixture(Some(weights()), "review").await;
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _default = tracing::dispatcher::set_default(&dispatch);
    for seed in 0..16 {
        let prepared = admit(&fixture, seed, &intent(&[], Some("agent-view"))).await.expect("admitted");
        let chosen = selector(&prepared);
        assert_eq!(setting(&prepared, "model").expect("drawn").value, "strong", "`plain` has no harness left");
        assert_ne!(chosen.shape.as_deref(), Some("tui"));
        assert!(matches!(chosen.shape.as_deref(), Some("feeder" | "app-server")), "{chosen:?}");
    }
    let logs = logs.text();
    assert!(logs.contains("dispatch.draw"), "{logs}");
    assert!(logs.contains("seed=15"), "{logs}");
    assert!(logs.contains("no shape it declares runs in the agent-view surface"), "{logs}");
    assert!(logs.contains("no harness left runs it in the agent-view surface"), "{logs}");
}

// Behaviour (#4958): a workflow naming its own surface, as a conversation names the agent view, is
// drawn for it; `--surface` still overrides it.
#[tokio::test(start_paused = true)]
async fn a_workflows_own_surface_steers_the_draw_unless_the_start_names_one() {
    let fixture = fixture_with(Some(weights()), Selector::for_capability("review"), Some(DispatchSurface::AgentView)).await;
    for seed in 0..8 {
        let own = selector(&admit(&fixture, seed, &intent(&[], None)).await.expect("admitted"));
        assert!(matches!(own.shape.as_deref(), Some("feeder" | "app-server")), "{own:?}");
        let pinned = selector(&admit(&fixture, seed, &intent(&[], Some("cli"))).await.expect("admitted"));
        assert!(!matches!(pinned.shape.as_deref(), Some("feeder" | "app-server")), "{pinned:?}");
    }
}

// `--agent` pins the capability exactly as before: nothing is drawn, and the choice is recorded
// at the override layer without a probability.
#[tokio::test(start_paused = true)]
async fn agent_pins_exactly_and_is_recorded_as_a_pin() {
    let fixture = fixture(Some(weights()), "code").await;
    let mut pinned = intent(&[], None);
    pinned.agent_overrides = vec![AgentOverride {
        capability: "code".into(),
        adapter: "codex".into(),
        model: Some("gpt-pinned".into()),
        shape: Some("app-server".into()),
    }];
    for seed in 0..4 {
        let prepared = admit(&fixture, seed, &pinned).await.expect("admitted");
        let chosen = selector(&prepared);
        assert_eq!(
            (chosen.adapter.as_deref(), chosen.model.as_deref(), chosen.shape.as_deref()),
            (Some("codex"), Some("gpt-pinned"), Some("app-server"))
        );
        for field in ["agent", "model", "shape"] {
            let recorded = setting(&prepared, field).expect("recorded");
            assert_eq!((recorded.layer.as_str(), recorded.probability, recorded.weights_version), ("dispatch", None, None), "{field}");
        }
    }
}

// A fleet without a DispatchWeights record draws from the built-in weights, which choose what
// the seeded capability table did.
#[tokio::test(start_paused = true)]
async fn without_a_record_the_builtin_weights_choose_as_before() {
    let fixture = fixture(None, "coding").await;
    let prepared = admit(&fixture, 1, &intent(&[], None)).await.expect("admitted");
    let chosen = selector(&prepared);
    assert_eq!((chosen.adapter.as_deref(), chosen.model.as_deref()), (Some("codex"), None));
    let model = setting(&prepared, "model").expect("drawn");
    assert_eq!(
        (model.value.as_str(), model.probability, model.weights_version.as_deref()),
        ("codex-default", Some(Weight(1.0)), Some("builtin"))
    );
}

// A role whose every candidate the weights exclude is refused at admission, naming the role;
// `--agent` draws nothing, so the same convoy pinned to a harness is admitted.
#[tokio::test(start_paused = true)]
async fn a_role_with_nothing_left_to_draw_is_refused_unless_agent_pins_it() {
    let mut zeroed = weights();
    zeroed.features.insert("ui".into(), BTreeMap::from([("strong".into(), Weight(0.0)), ("cheap".into(), Weight(0.0))]));
    let fixture = fixture(Some(zeroed), "code").await;
    let refused = admit(&fixture, 3, &intent(&["ui"], None)).await.err().expect("nothing to draw");
    assert!(refused.contains("role `coder`"), "{refused}");
    let mut pinned = intent(&["ui"], None);
    pinned.agent_overrides = vec![AgentOverride { capability: "code".into(), adapter: "codex".into(), model: None, shape: None }];
    let prepared = admit(&fixture, 3, &pinned).await.expect("a pin draws nothing");
    assert_eq!(selector(&prepared).adapter.as_deref(), Some("codex"));
}

// A workflow pinning a model the weights name by its neutral id reaches each drawn harness as
// that harness spells it; one pinning a harness's spelling is drawn only onto the harnesses that
// spell it so. The pin is the workflow's, not drawn.
#[tokio::test(start_paused = true)]
async fn a_pinned_model_reaches_the_drawn_harness_in_its_spelling() {
    let pinned = |model: &str| Selector { model: Some(model.into()), ..Selector::for_capability("code") };
    let fixture = fixture_with(Some(weights()), pinned("strong"), None).await;
    let mut harnesses = std::collections::BTreeSet::new();
    for seed in 0..16 {
        let prepared = admit(&fixture, seed, &intent(&[], None)).await.expect("admitted");
        let chosen = selector(&prepared);
        let spelled = match chosen.adapter.as_deref() {
            Some("codex") => "gpt-strong",
            Some("dummy") => "dummy-strong",
            other => panic!("not a harness running `strong`: {other:?}"),
        };
        assert_eq!(chosen.model.as_deref(), Some(spelled), "{chosen:?}");
        assert_eq!(setting(&prepared, "model").map(|model| model.layer), Some("convoy:workflow".to_owned()));
        harnesses.extend(chosen.adapter);
    }
    assert_eq!(harnesses.len(), 2, "both harnesses running `strong` are drawn: {harnesses:?}");

    let fixture = fixture_with(Some(weights()), pinned("gpt-strong"), None).await;
    for seed in 0..16 {
        let chosen = selector(&admit(&fixture, seed, &intent(&[], None)).await.expect("admitted"));
        assert_eq!((chosen.adapter.as_deref(), chosen.model.as_deref()), (Some("codex"), Some("gpt-strong")), "seed {seed}");
    }

    // Pinning harness and shape as well changes nothing about the spelling, and nothing is
    // recorded as drawn.
    let whole = Selector { adapter: Some("dummy".into()), shape: Some("tui".into()), ..pinned("strong") };
    let fixture = fixture_with(Some(weights()), whole, None).await;
    let prepared = admit(&fixture, 5, &intent(&[], None)).await.expect("admitted");
    let chosen = selector(&prepared);
    assert_eq!(
        (chosen.adapter.as_deref(), chosen.model.as_deref(), chosen.shape.as_deref()),
        (Some("dummy"), Some("dummy-strong"), Some("tui"))
    );
    for field in ["agent", "model", "shape"] {
        assert_eq!(setting(&prepared, field).map(|setting| setting.layer), Some("convoy:workflow".to_owned()), "{field}");
    }
}
