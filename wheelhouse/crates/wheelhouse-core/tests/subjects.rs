use std::io::Cursor;
use wheelhouse_core::{
    replay::{self, read, Replay},
    sidebar::{Action, HostEffect},
    EntityRef, MetadataPatch, MetadataValue, Sidebar,
};

fn reference(kind: &str, id: &str) -> EntityRef {
    EntityRef::new(replay::PROVIDER, kind, id)
}
fn replay() -> Replay {
    Replay::new(read(Cursor::new(include_str!("../../../fixtures/subject-entities.jsonl"))).unwrap()).unwrap()
}

// The connector must preserve entity-ref identity and known facts while ignoring
// future value kinds; malformed known values remain errors.
#[test]
fn connector_decodes_refs_and_ignores_unknown_values() {
    for kind in ["convoy", "cr", "issue", "forge", "role"] {
        let input = serde_json::json!({
            "target":{"kind":"entity","value":{"kind":kind,"id":"test"}}, "source_id":"test",
            "set":{
                "refs":{"value":{"type":"entity-refs","value":[{"kind":"convoy","id":"build"}]}},
                "future":{"value":{"type":"future-kind","value":{"arbitrary":true}}},
                "display.label":{"value":{"type":"text","value":"Known"}}
            }
        });
        let patch: MetadataPatch = serde_json::from_value(input).unwrap();
        assert_eq!(patch.set.len(), 2);
        assert_eq!(
            patch.set["refs"].value,
            // The wire names no provider; applying the patch stamps one.
            MetadataValue::EntityRefs(vec![EntityRef::new("", "convoy", "build")])
        );
        assert_eq!(serde_json::from_value::<MetadataPatch>(serde_json::to_value(&patch).unwrap()).unwrap(), patch);
    }
    let bad = serde_json::json!({"target":{"kind":"entity","value":{"kind":"forge","id":"test"}},"source_id":"test","set":{"bad":{"value":{"type":"entity-refs","value":["invalid"]}}}});
    assert!(serde_json::from_value::<MetadataPatch>(bad).is_err());
}

// Published subjects are joined under their convoy through subject_of; numeric
// text order crosses digit widths, duplicates do not duplicate rows, and live
// relationship patches rebuild the placement without restarting the sidebar.
#[test]
fn subjects_render_in_natural_order_and_rejoin_after_link_updates() {
    let mut sidebar = Sidebar::new(include_str!("../../../templates/flotilla-default.kdl")).unwrap();
    let mut replay = replay();
    replay.advance_to(&mut sidebar, 0).unwrap();
    let snapshot = sidebar.snapshot();
    let project = &snapshot.surface.sections.iter().find(|s| s.name == "tree").unwrap().nodes[0];
    let convoy = project.children.iter().find(|n| n.entity.kind == "convoy").unwrap();
    assert_eq!(
        convoy.children.iter().map(|n| n.entity.id.as_str()).collect::<Vec<_>>(),
        vec!["github/org/b!281", "github/org/a!1000", "github/org/a#115"]
    );
    let role = project.children.iter().find(|n| n.entity.kind == "role").unwrap();
    assert!(role.content.fields.iter().any(|field| field.value == "working"));
    assert!(role.content.fields.iter().any(|field| field.value == "Planning"));
    replay.advance_to(&mut sidebar, 1000).unwrap();
    let changed = sidebar.snapshot();
    assert!(changed.revision > snapshot.revision);
    let project = &changed.surface.sections.iter().find(|s| s.name == "tree").unwrap().nodes[0];
    let convoy = project.children.iter().find(|n| n.entity.kind == "convoy").unwrap();
    assert_eq!(convoy.children.len(), 2);
    assert!(convoy.children.iter().all(|n| n.entity.id != "github/org/a!1000"));
}

// Row activation and the copy action must both go to the subject's page.
#[test]
fn subject_click_and_copy_go_to_its_page() {
    let mut sidebar = Sidebar::new(include_str!("../../../templates/flotilla-default.kdl")).unwrap();
    replay().advance_to(&mut sidebar, 0).unwrap();
    for (kind, id, url) in [
        ("cr", "github/org/b!281", "https://github.com/org/b/pull/281"),
        ("cr", "github/org/a!1000", "https://github.com/org/a/pull/1000"),
        ("issue", "github/org/a#115", "https://github.com/org/a/issues/115"),
    ] {
        let entity = reference(kind, id);
        assert_eq!(sidebar.dispatch(Action::Activate { entity: entity.clone() }).unwrap(), vec![HostEffect::OpenUrl { url: url.into() }]);
        assert_eq!(sidebar.dispatch(Action::CopySubjectUrl { entity }).unwrap(), vec![HostEffect::CopyUrl { url: url.into() }]);
    }
    let snapshot = sidebar.snapshot();
    let convoy = snapshot.surface.sections.iter().find(|s| s.name == "tree").unwrap().nodes[0]
        .children
        .iter()
        .find(|n| n.entity.kind == "convoy")
        .unwrap();
    let key = convoy.children[0].key.clone();
    assert_eq!(
        sidebar.dispatch(Action::ActivatePlacement { key }).unwrap(),
        vec![HostEffect::OpenUrl { url: "https://github.com/org/b/pull/281".into() }]
    );
    assert!(sidebar.dispatch(Action::CopySubjectUrl { entity: reference("issue", "unknown") }).is_err());
}

// The page is read on every action. One that isn't the web's, or is withdrawn,
// is neither opened nor copied, and the person is told which Forge to look at.
#[test]
fn a_subject_without_a_page_says_why() {
    let mut sidebar = Sidebar::new(include_str!("../../../templates/flotilla-default.kdl")).unwrap();
    let entity = reference("issue", "forge:lab/repo:org%2Fb/issue:7");
    let publish = |sidebar: &mut Sidebar, set: serde_json::Value, unset: serde_json::Value| {
        let patch = serde_json::json!({"target": {"kind": "entity", "value": entity}, "source_id": "flotilla", "set": set, "unset": unset});
        sidebar.apply(0, replay::PROVIDER, [serde_json::from_value::<MetadataPatch>(patch).unwrap()]).unwrap();
    };
    let text = |value: &str| serde_json::json!({"value": {"type": "text", "value": value}});
    let entity = reference("issue", "forge:lab/repo:org%2Fb/issue:7");
    let why = "No page to open for org/b#7: flotilla gives no address for it. Is its Forge, lab, declared?";
    let says_why = |sidebar: &mut Sidebar| {
        assert!(!sidebar.offers(&entity).has_link);
        assert_eq!(sidebar.dispatch(Action::Activate { entity: entity.clone() }).unwrap(), [HostEffect::Say { text: why.into() }]);
        assert_eq!(sidebar.dispatch(Action::CopySubjectUrl { entity: entity.clone() }).unwrap_err(), why);
    };
    publish(&mut sidebar, serde_json::json!({"display.label": text("org/b#7")}), serde_json::json!([]));
    says_why(&mut sidebar);
    publish(&mut sidebar, serde_json::json!({"subject.web_url": text("javascript:alert(7)")}), serde_json::json!([]));
    says_why(&mut sidebar);
    let url = "https://lab.example/org/b/issues/7";
    publish(&mut sidebar, serde_json::json!({"subject.web_url": text(url)}), serde_json::json!([]));
    assert!(sidebar.offers(&entity).has_link);
    assert_eq!(sidebar.dispatch(Action::Activate { entity: entity.clone() }).unwrap(), [HostEffect::OpenUrl { url: url.into() }]);
    publish(&mut sidebar, serde_json::json!({}), serde_json::json!(["subject.web_url"]));
    says_why(&mut sidebar);
}
