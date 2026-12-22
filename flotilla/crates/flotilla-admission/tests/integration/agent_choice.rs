use flotilla_admission::convoy_admission::{choose_agents, AgentDraw};
use flotilla_admission::random::SeededRandom;
use flotilla_protocol::AgentOverride;
use flotilla_resources::DispatchWeightsSpec;
use flotilla_resources::{CrewSource, CrewSpec, ResolvedCascade, RoleDefinition, Selector, WorkflowTemplateSpec};
use flotilla_schema::Text;
use hegel::generators as gs;

fn builtin<T>(then: impl FnOnce(&AgentDraw<'_>) -> T) -> T {
    let weights = DispatchWeightsSpec::builtin();
    let random = SeededRandom::new(7);
    then(&AgentDraw {
        weights: &weights,
        version: "builtin".into(),
        features: &[],
        surface: None,
        surface_requested: false,
        accounts: &Default::default(),
        pick: flotilla_admission::agent_draw::Pick::Random(&random),
        supposed: &Default::default(),
    })
}

fn workflow(selector: Selector) -> WorkflowTemplateSpec {
    let source = CrewSource::Agent { selector, prompt: None, brief_template: None };
    WorkflowTemplateSpec::builder().roles(vec![CrewSpec::builder().role("coder".into()).source(source).build()]).build()
}

fn chosen(workflow: &WorkflowTemplateSpec) -> Selector {
    match &workflow.roles[0].source {
        CrewSource::Agent { selector, .. } => selector.clone(),
        CrewSource::Tool { .. } => unreachable!("an agent role"),
    }
}

fn some_of(
    values: &'static [&'static str],
) -> hegel::generators::OptionalGenerator<hegel::generators::SampledFromGenerator<'static, String>, String> {
    gs::optional(gs::sampled_from(values.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>()))
}

// A convoy-start override replaces its capability's whole choice; without one, each field the
// workflow's selector leaves out comes from the role's definition, and one left out of both
// stays empty so the connector's default reaches it at launch.
#[hegel::test]
fn an_override_wins_then_the_workflow_then_the_role_and_omissions_stay_empty(tc: hegel::TestCase) {
    let template = Selector {
        capability: "code".into(),
        adapter: Some("claude-code".into()),
        model: tc.draw(some_of(&["opus", "sonnet"])),
        shape: tc.draw(some_of(&["tui", "sdk"])),
    };
    let role = RoleDefinition {
        model: tc.draw(some_of(&["fable", "haiku"])).map(Text::from),
        shape: tc.draw(some_of(&["tui", "sdk"])).map(Text::from),
        ..Default::default()
    };
    let overridden = tc.draw(gs::booleans());
    let choice = AgentOverride {
        capability: "code".into(),
        adapter: Some("claude-code".into()),
        model: tc.draw(some_of(&["opus-5"])),
        shape: tc.draw(some_of(&["tui", "sdk"])),
    };
    let overrides = if overridden { vec![choice.clone()] } else { Vec::new() };
    let mut cascade = ResolvedCascade::default();
    cascade.roles.insert("coder".into(), role.clone());
    let mut admitted = workflow(template.clone());

    builtin(|draw| choose_agents(&mut admitted, &mut cascade, &overrides, "dispatch", draw)).expect("claude-code declares these");

    let selector = chosen(&admitted);
    let (model, shape) = match overridden {
        true => (choice.model, choice.shape),
        false => (template.model.clone().or(role.model.map(String::from)), template.shape.clone().or(role.shape.map(String::from))),
    };
    assert_eq!((selector.model.clone(), selector.shape.clone()), (model, shape));
    let recorded = cascade.settings.get("roles.coder.shape").map(|setting| (setting.value.clone(), setting.layer.clone()));
    match (overridden, &template.shape) {
        (true, _) => assert_eq!(recorded, selector.shape.map(|shape| (shape, "dispatch".to_owned()))),
        (false, Some(shape)) => assert_eq!(recorded, Some((shape.clone(), "convoy:workflow".to_owned()))),
        (false, None) => {}
    }
}

// A shape the role's harness does not declare is refused at admission, naming the role.
#[test]
fn a_shape_its_harness_does_not_declare_is_refused() {
    let selector = Selector { capability: "code".into(), adapter: Some("codex".into()), model: None, shape: Some("sdk".into()) };
    let refused = builtin(|draw| choose_agents(&mut workflow(selector), &mut ResolvedCascade::default(), &[], "dispatch", draw))
        .expect_err("codex has no sdk");
    assert!(refused.contains("role `coder`") && refused.contains("`sdk` is not a shape"), "{refused}");
}
