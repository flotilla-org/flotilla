//! A failed convoy stays published, resumable, until it is abandoned at its
//! home. Dismissing one abandons it there, and it leaves the tree when
//! Flotilla publishes it abandoned: nothing here hides it.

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

#[test]
fn a_failed_convoy_is_abandoned_at_its_home() {
    let mut fleet = fleet_with("Failed");
    assert!(in_tree(&fleet), "Flotilla still publishes it, so it shows");
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let effects = fleet.sidebar.dispatch(Action::DismissConvoy { entity: convoy }).unwrap();
    let [HostEffect::RunCommand { argv }] = effects.as_slice() else { panic!("{effects:?}") };
    assert_eq!(argv.join(" "), "flotilla host feta convoy abandon c1@wheelhouse --reason Dismissed from Wheelhouse");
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
