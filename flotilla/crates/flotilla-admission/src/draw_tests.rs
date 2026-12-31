//! The weighted model and harness draw (#4783), through admission's public path with a fixed seed:
//! a convoy started without `--agent` is admitted with each role's model and harness drawn from
//! the fleet's dispatch weights and recorded as `sampled` with its probability and the weights'
//! version.

use std::collections::BTreeMap;
use std::sync::Arc;

use flotilla_protocol::{AgentOverride, ConvoyStartIntent};
use flotilla_resources::{
    dispatch_weights::FLEET_WEIGHTS, CredentialConsumer, CrewSource, CrewSpec, DispatchSurface, DispatchWeights, DispatchWeightsSpec,
    FamilyNames, FeatureRow, FeatureSource, HarnessWeights, InputMeta, PrincipalRef, Project, ProjectRepositorySpec, ProjectSpec,
    Repository, RepositorySpec, ResolvedSetting, Selector, VesselRequirement, Weight, WorkflowTemplate, WorkflowTemplateSpec,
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
        models: models.iter().map(|(model, spelling)| ((*model).to_owned(), FamilyNames::from(*spelling))).collect(),
    };
    DispatchWeightsSpec {
        models: BTreeMap::from([
            ("code".to_owned(), row(&[("cheap", 1.0), ("strong", 3.0)])),
            ("review".to_owned(), row(&[("plain", 4.0), ("strong", 1.0)])),
        ]),
        features: BTreeMap::from([("ui".to_owned(), FeatureRow::of(row(&[("strong", 0.0)])))]),
        harnesses: BTreeMap::from([
            ("codex".to_owned(), harness(1.0, &[("cheap", ""), ("strong", "gpt-strong")])),
            ("dummy".to_owned(), harness(3.0, &[("strong", "dummy-strong")])),
            ("terminal-only".to_owned(), harness(1.0, &[("plain", "plain")])),
        ]),
        ..Default::default()
    }
}

async fn fixture(weights: Option<DispatchWeightsSpec>, capability: &str) -> HandlerContractFixture {
    fixture_with(weights, Selector::for_capability(capability), None).await
}

/// A fixture whose workflow's one agent role selects with `selector`, drawn for the workflow's own
/// `surface` when it names one. The project is granted one account, a Codex login.
async fn fixture_with(
    weights: Option<DispatchWeightsSpec>,
    selector: Selector,
    surface: Option<DispatchSurface>,
) -> HandlerContractFixture {
    let fixture = fixture_without_accounts(weights, selector, surface).await;
    account(&fixture, "codex-a", CredentialConsumer::CodexOauth { account_email: "codex-a@example.com".into() }).await;
    fixture
}

async fn fixture_without_accounts(
    weights: Option<DispatchWeightsSpec>,
    selector: Selector,
    surface: Option<DispatchSurface>,
) -> HandlerContractFixture {
    let fixture = handler_contract_fixture().await;
    flotilla_engine_messages_testkit::designate_fleet(fixture.engine.reads(), "flotilla").await;
    // A host whose crews can run every harness the weights name, at any version admission asks.
    let grants = [flotilla_resources::FulfilmentGrant("tool:fearnought".into())].into();
    register_host_direct_kind_with(&fixture.engine.engine, "host", grants, |status| {
        let harnesses = ["claude-code", "codex", "dummy", "terminal-only"];
        status.capabilities.insert(flotilla_resources::AGENT_ADAPTERS_CAPABILITY.into(), serde_json::json!(harnesses));
        // The accounts the tests grant (#5044).
        let held = serde_json::json!(["claude-a", "claude-b", "codex-a"]);
        status.capabilities.insert(flotilla_resources::HELD_CREDENTIALS_CAPABILITY.into(), held);
        let observed = flotilla_resources::FulfilmentFacts {
            harnesses: harnesses
                .iter()
                .map(|name| ((*name).to_owned(), flotilla_resources::HarnessFacts { version: "999.0.0".into(), models: BTreeMap::new() }))
                .collect(),
            toolchains: BTreeMap::new(),
            capabilities: BTreeMap::new(),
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
        adapter: Some("codex".into()),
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
    zeroed.features.insert("ui".into(), FeatureRow::of(BTreeMap::from([("strong".into(), Weight(0.0)), ("cheap".into(), Weight(0.0))])));
    let fixture = fixture(Some(zeroed), "code").await;
    let refused = admit(&fixture, 3, &intent(&["ui"], None)).await.err().expect("nothing to draw");
    assert!(refused.contains("role `coder`"), "{refused}");
    let mut pinned = intent(&["ui"], None);
    pinned.agent_overrides = vec![AgentOverride { capability: "code".into(), adapter: Some("codex".into()), model: None, shape: None }];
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

/// A harness row of `weight` running each family as the given names, by weight.
fn versioned(weight: f64, families: &[(&str, &[(&str, f64)])]) -> HarnessWeights {
    HarnessWeights {
        weight: Weight(weight),
        models: families
            .iter()
            .map(|(family, names)| {
                let names = names.iter().map(|(name, weight)| ((*name).to_owned(), Weight(*weight))).collect();
                ((*family).to_owned(), FamilyNames::Weighted(names))
            })
            .collect(),
    }
}

// Behaviour (#5044): once the family and harness are drawn, one more draw picks the harness's name
// for the family in proportion to its weight, recorded beside the family as `version` with its
// probability; a name weighted 0 is never drawn, and the one left is certain.
#[tokio::test(start_paused = true)]
async fn two_versions_in_a_family_are_drawn_in_proportion_and_one_weighted_zero_never() {
    let mixture = |old: f64| DispatchWeightsSpec {
        models: BTreeMap::from([("code".to_owned(), BTreeMap::from([("strong".to_owned(), Weight(1.0))]))]),
        harnesses: BTreeMap::from([("dummy".to_owned(), versioned(1.0, &[("strong", &[("strong-new", 3.0), ("strong-old", old)])]))]),
        ..Default::default()
    };
    let fixture = fixture(Some(mixture(1.0)), "code").await;
    let mut counts = BTreeMap::<String, u32>::new();
    const SEEDS: u64 = 200;
    for seed in 0..SEEDS {
        let prepared = admit(&fixture, seed, &intent(&[], None)).await.expect("admitted");
        let (model, version) = (setting(&prepared, "model").expect("family"), setting(&prepared, "version").expect("version"));
        assert_eq!((model.value.as_str(), model.layer.as_str(), p(&Some(model.clone()))), ("strong", "sampled", 1.0));
        let expected = match version.value.as_str() {
            "strong-new" => 0.75,
            "strong-old" => 0.25,
            other => panic!("not a version of `strong`: {other}"),
        };
        assert_eq!((version.layer.as_str(), p(&Some(version.clone()))), ("sampled", expected));
        assert_eq!(selector(&prepared).model.as_deref(), Some(version.value.as_str()), "the selector runs the version drawn");
        *counts.entry(version.value).or_default() += 1;
    }
    let new = f64::from(counts["strong-new"]) / SEEDS as f64;
    assert!((0.65..0.85).contains(&new), "drawn in proportion to 3:1, got {counts:?}");

    let zeroed = fixture_with(Some(mixture(0.0)), Selector::for_capability("code"), None).await;
    for seed in 0..32 {
        let version = setting(&admit(&zeroed, seed, &intent(&[], None)).await.expect("admitted"), "version").expect("version");
        assert_eq!((version.value.as_str(), p(&Some(version.clone()))), ("strong-new", 1.0), "seed {seed}");
    }
}

/// A Claude subscription credential `name`, granted to the fixture's project.
async fn claude_account(fixture: &HandlerContractFixture, name: &str) {
    account(fixture, name, CredentialConsumer::ClaudeOauth { account_email: format!("{name}@example.com").into() }).await;
}

/// The credential `name` for `consumer`, granted to the fixture's project.
async fn account(fixture: &HandlerContractFixture, name: &str, consumer: CredentialConsumer) {
    use flotilla_resources::{
        CredentialGrant, CredentialGrantSelector, CredentialGrantSpec, CredentialLifecycle, CredentialPlacementRequirements,
        CredentialSource, CredentialSpec, CredentialSpecSpec,
    };
    let reads = fixture.engine.reads();
    let declaration = CredentialSpecSpec {
        consumer,
        source: CredentialSource::Env { name: "TOKEN".into() },
        lifecycle: CredentialLifecycle::Static,
        placement: CredentialPlacementRequirements::default(),
        authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
    };
    reads.keyed::<CredentialSpec>().create("flotilla", &InputMeta::builder().name(name.into()).build(), declaration).await.expect("cred");
    let grant = CredentialGrantSpec::builder()
        .selector(CredentialGrantSelector::builder().projects(["project".to_owned()].into()).build())
        .credentials([name.to_owned()].into())
        .build();
    let meta = InputMeta::builder().name(format!("{name}-grant")).build();
    reads.keyed::<CredentialGrant>().create("flotilla", &meta, grant).await.expect("grant");
}

/// Records on an earlier convoy's binding of credential `name` the usage limit Claude Code
/// reported, resetting `hours` from now (#4906).
async fn at_limit(fixture: &HandlerContractFixture, name: &str, hours: i64) -> String {
    use crate::account_access::{binding_record, Candidate, Requester, RequesterAlternatives, Selected};
    use flotilla_resources::account_access::{AccessName, CredentialName, Selection, UsageLimitEntry};
    let accounts = &fixture.engine.engine.ports.accounts;
    let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
    let access = AccessName("claude:subscription".into());
    let convoy = format!("earlier-{name}");
    let requester = Requester { vessel: "work".into(), role: "coder".into(), item: "claude-code".into(), access: access.clone() };
    let credential = CredentialName(name.to_owned().into());
    let candidate = Candidate { account: None, grants: BTreeMap::new(), epoch: 1, binaries: Default::default() };
    let alternatives =
        RequesterAlternatives { requester, candidates: BTreeMap::from([(credential.clone(), candidate)]), exclusions: BTreeMap::new() };
    let selected = Selected { credential, selection: Selection::Draw { index: 0, chance_ppm: None }, working: Default::default() };
    let pending = binding_record(Some("project"), &convoy, &alternatives, selected, now).expect("binding");
    accounts.open("flotilla", vec![pending]).await.expect("open");
    let binding = accounts.requester_binding("flotilla", &convoy, "coder", &access).await.expect("read").expect("bound");
    let resets = flotilla_resources::clock::now() + chrono::Duration::hours(hours);
    let limit = UsageLimitEntry {
        notice: "You've hit your weekly limit".into(),
        resets_at: flotilla_schema::Timestamp::from_datetime(&resets),
        observed_at: now,
    };
    assert!(accounts.observe_limit("flotilla", &binding, limit).await.expect("limit"), "recorded");
    resets.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// `code` on one family that Claude Code runs at weight 9 and the dummy harness at weight 1.
fn claude_or_dummy() -> DispatchWeightsSpec {
    let row = BTreeMap::from([("strong".to_owned(), Weight(1.0))]);
    DispatchWeightsSpec {
        models: BTreeMap::from([("code".to_owned(), row)]),
        harnesses: BTreeMap::from([
            ("claude-code".to_owned(), HarnessWeights { weight: Weight(9.0), models: [("strong".to_owned(), "opus".into())].into() }),
            ("dummy".to_owned(), HarnessWeights { weight: Weight(1.0), models: [("strong".to_owned(), "dummy-strong".into())].into() }),
        ]),
        ..Default::default()
    }
}

// Behaviour (#5044): accounts are checked before the model. With every Claude account granted to
// the project at a reported limit, Claude Code is dropped before the draw, so the start succeeds on
// the other weighted harness, and the `dispatch.draw` working names each account and its reset.
#[tokio::test(start_paused = true)]
async fn with_every_claude_account_at_a_limit_the_start_runs_on_another_harness() {
    let fixture = fixture(Some(claude_or_dummy()), "code").await;
    claude_account(&fixture, "claude-a").await;
    claude_account(&fixture, "claude-b").await;
    let reset_a = at_limit(&fixture, "claude-a", 5).await;
    let reset_b = at_limit(&fixture, "claude-b", 2).await;
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _default = tracing::dispatcher::set_default(&dispatch);
    for seed in 0..16 {
        let prepared = admit(&fixture, seed, &intent(&[], None)).await.expect("admitted on the other harness");
        let agent = setting(&prepared, "agent").expect("drawn");
        assert_eq!((agent.value.as_str(), p(&Some(agent.clone()))), ("dummy", 1.0), "seed {seed}");
    }
    let logs = logs.text();
    for named in ["claude-a", "claude-b", reset_a.as_str(), reset_b.as_str(), "no usable account for `claude:subscription`"] {
        assert!(logs.contains(named), "the working names {named}: {logs}");
    }
}

// Behaviour (#4377): Codex is drawn only with a login. With none granted the draw drops it, a start
// naming it is refused with the reason, and with no account for any harness the refusal names each;
// once a login is granted the same start runs on it.
#[tokio::test(start_paused = true)]
async fn codex_is_drawn_only_with_a_login() {
    let without = |weights| fixture_without_accounts(Some(weights), Selector::for_capability("code"), None);
    let fixture = without(weights()).await;
    for seed in 0..16 {
        let prepared = admit(&fixture, seed, &intent(&[], None)).await.expect("admitted on the other harness");
        assert_eq!(setting(&prepared, "agent").expect("drawn").value, "dummy", "seed {seed}");
    }
    let mut named = intent(&[], None);
    named.agent_overrides = vec![AgentOverride { capability: "code".into(), adapter: Some("codex".into()), model: None, shape: None }];
    let refused = admit(&fixture, 1, &named).await.err().expect("named without a login");
    assert!(refused.contains("requires `codex:login`, but no CredentialGrant authorizes a credential that supplies it"), "{refused}");

    account(&fixture, "codex-a", CredentialConsumer::CodexOauth { account_email: "codex-a@example.com".into() }).await;
    let prepared = admit(&fixture, 1, &named).await.expect("admitted on the login");
    assert_eq!(selector(&prepared).adapter.as_deref(), Some("codex"));

    let mut both = claude_or_dummy();
    let codex = both.harnesses.remove("dummy").expect("a harness");
    both.harnesses.insert("codex".into(), codex);
    let refused = admit(&without(both).await, 1, &intent(&[], None)).await.err().expect("no account at all");
    for reason in [
        "harness `claude-code`: no CredentialGrant authorizes an account that supplies `claude:subscription`",
        "harness `codex`: no CredentialGrant authorizes an account that supplies `codex:login`",
    ] {
        assert!(refused.contains(reason), "{refused}");
    }
}

/// Has the fixture's host offer a drydockd's sandboxes by the kind `sandboxes`, captured or not.
async fn sandboxes(fixture: &HandlerContractFixture, captured: bool) {
    use flotilla_protocol::provider::{
        CheckoutStrategy, EnvironmentClass, ProviderAdvertisement, ProviderCapabilities, ProviderCapture, ProviderKind, ProviderReadiness,
        PublicationId,
    };
    use flotilla_resources::{FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, Host, ENVIRONMENT_PROVIDERS_CAPABILITY};
    let reads = fixture.engine.reads();
    let drydock = PublicationId { scope: "host".into(), name: "drydock".into() };
    let host = reads.listed::<Host>().get("flotilla", "host").await.expect("host");
    let mut status = host.status.expect("status");
    let provider = ProviderAdvertisement {
        instance: "vendor".into(),
        kind: Some(ProviderKind::new(EnvironmentClass::CloudSandbox, "fixture")),
        readiness: ProviderReadiness::Ready,
        drydock: Some(drydock.clone()),
        capture: captured.then(|| ProviderCapture { purser: "purser".into(), unmet: None }),
        capabilities: ProviderCapabilities { checkout_strategies: vec![CheckoutStrategy::CloneInVessel], ..Default::default() },
    };
    status.capabilities.insert(ENVIRONMENT_PROVIDERS_CAPABILITY.into(), serde_json::json!([provider]));
    reads.listed::<Host>().set_status("flotilla", "host", &host.metadata.resource_version, &status).await.expect("host status");
    let size = flotilla_resources::CloudSandboxSize { cpus: 1, memory_bytes: 1 << 30, disk_bytes: None };
    let kind = FulfilmentKindSpec::builder()
        .host_ref(String::new())
        .pool("fake-terminals".into())
        .realisation(FulfilmentRealisation::Drydock { drydock, provider: "vendor".into(), image: None, size })
        .build();
    reads.keyed::<FulfilmentKind>().create("flotilla", &InputMeta::builder().name("sandboxes".into()).build(), kind).await.expect("kind");
}

// Behaviour (#4377): a Codex start pinned to a kind whose provider captures its vessels' requests is
// refused as it is placed, with the reason. One whose provider does not capture them, and a Claude
// start on the captured kind, are not refused for it.
#[tokio::test(start_paused = true)]
async fn a_codex_start_on_a_captured_kind_is_refused_as_it_is_placed() {
    let reason = "a Codex login is not put into a captured vessel's requests";
    for (adapter, captured) in [("codex", true), ("codex", false), ("claude-code", true)] {
        let fixture = fixture(Some(weights()), "code").await;
        claude_account(&fixture, "claude-a").await;
        sandboxes(&fixture, captured).await;
        let mut pinned = intent(&[], None);
        pinned.placement_policy = Some("sandboxes".into());
        pinned.agent_overrides = vec![AgentOverride { capability: "code".into(), adapter: Some(adapter.into()), model: None, shape: None }];
        let refused = admit(&fixture, 1, &pinned).await.err().unwrap_or_default();
        assert_eq!(refused.contains(reason), adapter == "codex" && captured, "{adapter}, captured {captured}: {refused}");
    }
}

// Behaviour (#5044): with nothing usable left the start is refused, giving each reason and the
// earliest reset; a role pinned to an account (`--account`) keeps that meaning, so neither another
// usable account nor a harness that uses no account is a way round it.
#[tokio::test(start_paused = true)]
async fn with_nothing_usable_left_the_refusal_names_the_earliest_reset() {
    let mut weights = claude_or_dummy();
    weights.harnesses.remove("dummy");
    let fixture = fixture(Some(weights), "code").await;
    claude_account(&fixture, "claude-a").await;
    claude_account(&fixture, "claude-b").await;
    let late = at_limit(&fixture, "claude-a", 5).await;
    let early = at_limit(&fixture, "claude-b", 2).await;
    let refused = admit(&fixture, 1, &intent(&[], None)).await.err().expect("nothing usable");
    assert!(refused.contains("role `coder`") && refused.contains("harness `claude-code`"), "{refused}");
    assert!(refused.contains(&format!("the earliest account reset is {early}")), "{refused}");
    assert!(refused.contains(&late), "each reason is given: {refused}");

    // The pinned account is at its limit while another granted account is usable: the pin is not
    // traded for it.
    let fixture = fixture_with(Some(claude_or_dummy()), Selector::for_capability("code"), None).await;
    claude_account(&fixture, "claude-a").await;
    claude_account(&fixture, "claude-b").await;
    let reset = at_limit(&fixture, "claude-a", 3).await;
    let mut pinned = intent(&[], None);
    pinned.account_pins = vec![("coder".into(), "claude-a".into())];
    let refused = admit(&fixture, 1, &pinned).await.err().expect("the pinned account is at its limit");
    assert!(refused.contains("the role's account pin `claude-a` is at its usage limit"), "{refused}");
    assert!(refused.contains("dummy uses no account"), "{refused}");
    assert!(refused.contains(&format!("the earliest account reset is {reset}")), "{refused}");
}

// Behaviour (#5044): a feature row added through the table verbs, under a name the code has never
// seen and with the sentence saying when it applies, changes the draw for a task carrying it; a
// task without it draws as before. The working carries the sentence.
#[tokio::test(start_paused = true)]
async fn a_feature_row_added_through_the_verbs_changes_the_draw_for_a_task_carrying_it() {
    use flotilla_verbs::NativeVerb;
    let fixture = fixture(Some(weights()), "code").await;
    let weights = fixture.engine.reads().keyed::<DispatchWeights>();
    let fleet = flotilla_address::Address::fleet("flotilla").expect("fleet");
    let row = BTreeMap::from([
        ("metadata.name".to_owned(), serde_json::json!(FLEET_WEIGHTS)),
        ("metadata.namespace".to_owned(), serde_json::json!("flotilla")),
    ]);
    let subjects = [flotilla_verbs::Subject { address: fleet, row }];
    let caller = flotilla_protocol::CommandCaller {
        principal_ref: PrincipalRef::implicit_for_namespace("flotilla"),
        process: None,
        crew: None,
        host: None,
        via: None,
        session: None,
    };
    let call = flotilla_verbs::Call { caller: &caller, subjects: &subjects, invocation: "i-1" };
    const NEW: &str = "touches-the-wire-format";
    let sentence = "The task changes bytes another build reads.";
    let weigh = crate::weights_verbs::Weigh { weights: Arc::clone(&weights) };
    let params = serde_json::from_value(serde_json::json!({
        "table": "features", "row": NEW, "model": "cheap", "weight": 0.0, "applies_when": sentence,
    }))
    .expect("params");
    weigh.run(call, &params).await.expect("weighed");
    let stored = weights.get("flotilla", FLEET_WEIGHTS).await.expect("weights").spec;
    assert_eq!(stored.features[NEW].applies_when.as_deref(), Some(sentence));

    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _default = tracing::dispatcher::set_default(&dispatch);
    let mut without = std::collections::BTreeSet::new();
    for seed in 0..16 {
        let carried = admit(&fixture, seed, &intent(&[NEW], None)).await.expect("admitted");
        assert_eq!(setting(&carried, "model").expect("drawn").value, "strong", "seed {seed}: `{NEW}` zeroes `cheap`");
        without.insert(setting(&admit(&fixture, seed, &intent(&[], None)).await.expect("admitted"), "model").expect("drawn").value);
    }
    assert!(without.contains("cheap"), "a task without the feature still draws `cheap`: {without:?}");
    assert!(logs.text().contains(sentence), "the working gives the sentence");
}

// Behaviour (#5044): `--account` keeps its meaning and is recorded as a pin: the role runs only a
// harness that can use the pinned account, and the convoy's resolved settings record the account
// at the dispatch layer, never drawn.
#[tokio::test(start_paused = true)]
async fn an_account_pin_keeps_the_role_on_a_harness_that_uses_it_and_is_recorded_as_a_pin() {
    let fixture = fixture(Some(claude_or_dummy()), "code").await;
    claude_account(&fixture, "claude-a").await;
    claude_account(&fixture, "claude-b").await;
    let mut pinned = intent(&[], None);
    pinned.account_pins = vec![("coder".into(), "claude-b".into())];
    for seed in 0..8 {
        let prepared = admit(&fixture, seed, &pinned).await.expect("admitted");
        let agent = setting(&prepared, "agent").expect("drawn");
        assert_eq!((agent.value.as_str(), p(&Some(agent.clone()))), ("claude-code", 1.0), "seed {seed}: dummy uses no account");
        let account = setting(&prepared, "account").expect("recorded");
        assert_eq!((account.value.as_str(), account.layer.as_str(), account.probability), ("claude-b", "dispatch", None));
    }
}
