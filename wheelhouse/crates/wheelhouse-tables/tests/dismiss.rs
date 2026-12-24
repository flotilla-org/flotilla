//! A failed convoy stays published, resumable, until it is abandoned.
//! Dismissing one asks its fleet to, and it leaves the tree when Flotilla
//! publishes it abandoned: nothing here hides it. `binding.rs` has the asking
//! and what comes back.

mod support;

use support::*;
use wheelhouse_core::sidebar::{Action, HostEffect};

fn fleet_with(phase: &str) -> Fleet {
    let mut fleet = Fleet::new();
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", phase)]);
    fleet
}

fn in_tree(fleet: &Fleet) -> bool {
    fleet.tree().iter().any(|(_, kind, label)| kind == "convoy" && label == "coder")
}

/// Asked twice before the fleet answers, it is sent once. It can be asked
/// again once the first has failed, which clears what that said.
#[test]
fn a_dismissal_is_asked_once_until_it_is_answered() {
    let mut fleet = fleet_with("Failed");
    assert!(in_tree(&fleet), "Flotilla still publishes it, so it shows");
    let entity = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let dismiss = |fleet: &mut Fleet| fleet.sidebar.dispatch(Action::DismissConvoy { entity: entity.clone() }).unwrap();
    let effects = dismiss(&mut fleet);
    let [HostEffect::InvokeVerb { request_id, entity: asked, verb, .. }] = effects.as_slice() else { panic!("{effects:?}") };
    assert_eq!((asked, verb.as_str()), (&fleet.entity("convoy", "project:wheelhouse/convoy:c1"), "convoy.abandon"));
    assert!(dismiss(&mut fleet).is_empty());
    fleet.sidebar.complete(*request_id, Err("no".into()));
    assert_eq!(fleet.sidebar.snapshot().errors[0].message, "not dismissed: no");
    assert_eq!(dismiss(&mut fleet).len(), 1);
    assert!(fleet.sidebar.snapshot().errors.is_empty());
}

/// The newest refusal comes first, as a host may show only one, and a
/// person who has read them can clear them.
#[test]
fn the_newest_refusal_comes_first_and_can_be_cleared() {
    let mut fleet = fleet_with("Failed");
    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Failed"), convoy("c2", "wheelhouse", "other", "Failed")]);
    for id in ["c1", "c2"] {
        let entity = fleet.entity("convoy", &format!("project:wheelhouse/convoy:{id}"));
        let effects = fleet.sidebar.dispatch(Action::DismissConvoy { entity }).unwrap();
        let [HostEffect::InvokeVerb { request_id, .. }] = effects.as_slice() else { panic!("{effects:?}") };
        fleet.sidebar.complete(*request_id, Err(id.into()));
    }
    let said: Vec<String> = fleet.sidebar.snapshot().errors.into_iter().map(|error| error.message).collect();
    assert_eq!(said, ["not dismissed: c2", "not dismissed: c1"]);
    fleet.sidebar.clear_errors();
    assert!(fleet.sidebar.snapshot().errors.is_empty());
}

#[test]
fn only_a_failed_convoy_can_be_dismissed() {
    let mut fleet = fleet_with("Active");
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    assert!(fleet.sidebar.dispatch(Action::DismissConvoy { entity: convoy }).is_err());
}

#[test]
fn an_abandoned_convoy_leaves_the_tree() {
    let mut fleet = fleet_with("Failed");
    assert!(in_tree(&fleet));
    fleet.upsert("convoys", serde_json::json!(["c1"]), convoy("c1", "wheelhouse", "coder", "Abandoned"));
    assert!(!in_tree(&fleet), "{:?}", fleet.tree());
}

#[test]
fn only_a_failed_convoys_node_offers_dismiss() {
    for (phase, offered) in [("Failed", true), ("Active", false)] {
        let fleet = fleet_with(phase);
        let node = find(&fleet.sidebar, "convoy", "coder").expect("the convoy shows");
        assert_eq!(node.dismissible, offered, "{phase}");
    }
}
