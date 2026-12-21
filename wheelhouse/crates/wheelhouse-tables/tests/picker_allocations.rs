//! What a picker's frame costs in allocations (AGENTS.md, "Allocation";
//! flotilla#4962): native asks whether its workspace started a convoy, and
//! while one waits whether flotilla has published it, every frame. Neither
//! allocates, before a start or while one waits; the start itself is
//! counted and printed.

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use support::*;
use wheelhouse_core::lifecycle::Home;
use wheelhouse_core::picker::{Choices, ConvoyStart};
use wheelhouse_core::sidebar::{Action, Workspace};
use wheelhouse_core::tab_workspace_id;

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        System.alloc(layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        System.realloc(ptr, layout, size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations(f: impl FnOnce()) -> u64 {
    ALLOCATIONS.with(|n| n.set(0));
    COUNTING.with(|c| c.set(true));
    f();
    COUNTING.with(|c| c.set(false));
    ALLOCATIONS.with(Cell::get)
}

#[test]
fn a_pickers_frames_allocate_nothing_before_a_start_or_while_it_waits() {
    let mut fleet = crewed();
    let workspace = tab_workspace_id(7);
    let home = Home { group: None, project: Some("project:wheelhouse".into()) };
    fleet.sidebar.dispatch(Action::NewWorkspace { workspace, name: None, home }).unwrap();
    fleet.sidebar.observe(vec![Workspace { id: workspace, position: 0, name: "Workspace 1".into(), selected: true }], vec![]);
    // What native asks each frame: the view, then the tick before the next.
    let frame = |fleet: &Fleet| {
        let started = fleet.sidebar.started_convoy(workspace).is_some();
        std::hint::black_box(started && fleet.sidebar.started_convoy_published(workspace));
    };

    let idle: Vec<u64> = (0..200).map(|_| allocations(|| frame(&fleet))).collect();
    eprintln!("a picker's idle frame: {:?} allocations at most", idle.iter().max());
    assert!(idle.iter().all(|&n| n == 0), "an idle picker frame allocated: {idle:?}");

    let start = ConvoyStart {
        project: "wheelhouse".into(),
        workflow: Some("interactive-single".into()),
        brief: "Let's go over the picker".into(),
        title: None,
        choices: Choices::default(),
    };
    let started = allocations(|| drop(fleet.sidebar.dispatch(Action::StartConvoy { workspace, start }).unwrap()));
    eprintln!("Start: {started} allocations");
    assert!(fleet.sidebar.started_convoy(workspace).is_some());

    let waiting: Vec<u64> = (0..200).map(|_| allocations(|| frame(&fleet))).collect();
    eprintln!("a waiting picker's frame: {:?} allocations at most", waiting.iter().max());
    assert!(waiting.iter().all(|&n| n == 0), "a waiting picker's frame allocated: {waiting:?}");
}
