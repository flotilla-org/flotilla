//! What a described table's frame costs in allocations now that it holds
//! its server's verbs (wheelhouse#974): a counting global allocator, per
//! thread, around the calls native makes each frame. An idle frame
//! allocates nothing, and a busy one no more as frames go by: the verbs and
//! Item Actions are built when they come or are asked for, never each frame.
#[path = "support/served.rs"]
mod served;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Duration;

use binnacle_core::{Action, Viewport};
use binnacle_testkit::fake_tables::Step;
use served::{convoy, convoys, server, Host};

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

/// The allocations `f` makes on this thread.
fn allocations(f: impl FnOnce()) -> u64 {
    ALLOCATIONS.with(|n| n.set(0));
    COUNTING.with(|c| c.set(true));
    f();
    COUNTING.with(|c| c.set(false));
    ALLOCATIONS.with(Cell::get)
}

/// A frame as wheelhouse_table_frame draws it, handing nothing on.
fn frame(host: &mut Host) {
    host.table.pump(&mut host.grid, |_| {});
    host.table.tick(&mut host.grid, Duration::ZERO);
    host.table.pump(&mut host.grid, |_| {});
    host.table.fill(&mut host.grid, Viewport::new(2000.0, 2000.0));
}

#[test]
fn an_idle_frame_of_a_table_with_verbs_allocates_nothing() {
    let fake = server(convoys());
    let mut host = Host::open(&fake, "convoys");
    let row = host.focus_first();
    // The verbs have come: the row's menu offers them.
    host.menu_with("Look");
    host.grid.action(Action::Cancel);
    // A frame that takes in a message is not idle.
    host.settled(&fake);
    for _ in 0..3 {
        frame(&mut host);
    }
    let idle: Vec<u64> = (0..200).map(|_| allocations(|| frame(&mut host))).collect();
    eprintln!("idle frames: {:?} allocations each", idle.iter().max());
    assert!(idle.iter().all(|&n| n == 0), "an idle frame allocated: {idle:?}");
    // Item Actions are built when asked, not by the frame.
    let asked = allocations(|| drop(host.table.item_actions(row)));
    eprintln!("item actions for a row: {asked} allocations");
    assert!(asked > 0);
}

#[test]
fn a_busy_frames_cost_does_not_grow() {
    let fake = server(convoys());
    let mut host = Host::open(&fake, "convoys");
    host.focus_first();
    host.menu_with("Look");
    host.settled(&fake);
    for _ in 0..3 {
        frame(&mut host);
    }
    let mut busy = Vec::new();
    for n in 0..20 {
        let row = convoy("a", &format!("phase {n}"), "");
        let before = host.table.revision();
        fake.push(Step::Upsert { table: "convoys".into(), row });
        // The frame that took the row in, not one a wake left over from the
        // row before brought.
        busy.push(loop {
            host.wait();
            let cost = allocations(|| frame(&mut host));
            if host.table.revision() != before {
                break cost;
            }
        });
    }
    eprintln!("busy frames: {busy:?}");
    // The channel the rows come on allocates now and then, so a frame may
    // cost one more than another; it never climbs.
    let (first, last) = busy.split_at(busy.len() / 2);
    assert!(last.iter().max() <= first.iter().max(), "a busy frame's cost grew: {busy:?}");
}
