use std::collections::BTreeMap;

use flotilla_resources::*;

fn defaults(skill: &str) -> CrewDefaultsSpec {
    CrewDefaultsSpec {
        image: None,
        project_ref: None,
        default_workflow_ref: None,
        roles: BTreeMap::new(),
        skills: BTreeMap::from([("*".into(), vec![skill.into()])]),
    }
}

// CrewDefaults is a registered kind a manifest may declare, and its skill refs are validated
// before any write.
#[test]
fn registered_defaults_validate_their_skill_refs() {
    let meta = InputMeta::builder().name("fleet".to_string()).build();
    CrewDefaults::validate_spec(&meta, &defaults("a/b@testing")).expect("a well-formed skill ref");
    assert!(CrewDefaults::validate_spec(&meta, &defaults("../bad")).is_err(), "a malformed skill ref is refused");
    let document = serde_json::json!({"apiVersion":"flotilla.work/v1", "kind":"CrewDefaults", "metadata":{"name":"fleet"}, "spec":{"skills":{"*": ["a/b@testing"]}}});
    flotilla_store::validate_resource_document(&document).expect("a manifest declares the kind");
}
