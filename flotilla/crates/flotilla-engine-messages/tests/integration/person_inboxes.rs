//! The person roles' inboxes under the declared projects (#3108): each read takes them from the
//! Projects as they are declared then.

use flotilla_address::Address;
use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages_testkit::designate_fleet;
use flotilla_resources::{Project, ProjectSpec, RoleDefinition};
use flotilla_store::kind_ports::ApplyMeta;

const NAMESPACE: &str = "flotilla";

/// Project `name`, whose charter declares a role held by a person, if given with how it names them.
async fn project(home: &EngineHome, name: &str, held: Option<(&str, &str)>) {
    let mut spec = ProjectSpec::builder().display_name(name.into()).default_workflow_ref("work".into()).repositories(Vec::new()).build();
    if let Some((role, person)) = held {
        spec.role_definitions.insert(role.into(), RoleDefinition { principal: Some(person.into()), ..Default::default() });
    }
    home.keyed::<Project>().apply(NAMESPACE, ApplyMeta::named(name), spec).await.expect("project");
}

fn inbox(text: &str) -> Address {
    text.parse().expect("inbox")
}

// Behaviour: a charter's principal-backed role is a person inbox from the read after it is
// declared, and is not once the declaration or the project goes.
#[tokio::test]
async fn person_inboxes_follow_the_projects_changes() {
    let home = EngineHome::open_in("home", NAMESPACE);
    designate_fleet(home.reads(), NAMESPACE).await;
    let primitives = home.messages.primitives();
    let owner = inbox("project:alpha/role:owner");
    let operator = inbox("project:alpha/role:operator");

    let inboxes = primitives.person_inboxes(NAMESPACE).await.expect("inboxes");
    assert!(!inboxes.contains(&operator), "no project alpha yet: {inboxes:?}");

    for alice in ["principal:alice", "person:alice"] {
        project(&home, "alpha", Some(("owner", alice))).await;
        let inboxes = primitives.person_inboxes(NAMESPACE).await.expect("inboxes");
        assert!(inboxes.contains(&owner) && inboxes.contains(&operator), "alpha's declared and person roles: {inboxes:?}");
        let hers = primitives.person_role(NAMESPACE, Some("alice"), Some("alpha")).await.expect("alice's inbox");
        assert_eq!(hers, owner, "{alice}");
        assert_eq!(primitives.person_holding(NAMESPACE, &owner).await.expect("holder").as_deref(), Some("alice"), "{alice}");

        project(&home, "alpha", None).await;
        let inboxes = primitives.person_inboxes(NAMESPACE).await.expect("inboxes");
        assert!(!inboxes.contains(&owner) && inboxes.contains(&operator), "the declaration is gone: {inboxes:?}");
    }

    home.keyed::<Project>().delete(NAMESPACE, "alpha").await.expect("delete");
    let inboxes = primitives.person_inboxes(NAMESPACE).await.expect("inboxes");
    assert!(!inboxes.contains(&operator), "the project is gone: {inboxes:?}");
}
