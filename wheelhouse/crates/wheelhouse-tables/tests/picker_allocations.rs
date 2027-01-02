//! What a picker's frame costs in allocations (AGENTS.md, "Allocation"): native asks whether its workspace started a convoy, and
//! whether flotilla has published one a picker that stays did, every frame. Neither
//! allocates, before a start or while one waits; the start itself is
//! counted and printed.

mod support;

use rigging_alloc::allocations;
use support::*;
use wheelhouse_core::lifecycle::Home;
use wheelhouse_core::picker::{Choices, ConvoyStart};
use wheelhouse_core::sidebar::{Action, Workspace};
use wheelhouse_core::tab_workspace_id;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

#[test]
fn a_pickers_frames_allocate_nothing_before_a_start_or_while_it_waits() {
    let mut fleet = crewed();
    let workspace = tab_workspace_id(7);
    let home = Home { group: None, project: Some("project:wheelhouse".into()) };
    fleet.sidebar.dispatch(Action::NewWorkspace { workspace, name: None, home }).unwrap();
    fleet.sidebar.observe(vec![Workspace { id: workspace, position: 0, name: "Workspace 1".into(), selected: true }], vec![]);
    // What native asks each frame: the view, then the tick before the next.
    let frame = |fleet: &Fleet| {
        let stays = fleet.sidebar.started_convoy(workspace).is_some();
        std::hint::black_box((stays && fleet.sidebar.started_convoy_published(workspace), fleet.sidebar.has_start(workspace)));
    };

    let idle: Vec<u64> = (0..200).map(|_| allocations(|| frame(&fleet))).collect();
    eprintln!("a picker's idle frame: {:?} allocations at most", idle.iter().max());
    assert!(idle.iter().all(|&n| n == 0), "an idle picker frame allocated: {idle:?}");

    let start = ConvoyStart {
        project: "wheelhouse".into(),
        workflow: "conversation".into(),
        brief: "Let's go over the picker".into(),
        choices: Choices::default(),
        ..ConvoyStart::default()
    };
    let started = allocations(|| drop(fleet.sidebar.dispatch(Action::StartConvoy { workspace, start, stays: false }).unwrap()));
    eprintln!("Start: {started} allocations");
    assert!(fleet.sidebar.has_start(workspace));

    let waiting: Vec<u64> = (0..200).map(|_| allocations(|| frame(&fleet))).collect();
    eprintln!("a waiting picker's frame: {:?} allocations at most", waiting.iter().max());
    assert!(waiting.iter().all(|&n| n == 0), "a waiting picker's frame allocated: {waiting:?}");
}
