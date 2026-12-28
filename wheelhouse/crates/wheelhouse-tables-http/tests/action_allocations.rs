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
use binnacle_described::Schema;
use binnacle_testkit::fake_tables::{FakeTable, Step};
use serde_json::json;
use served::{convoy, convoys, crewed, hand, inbox_of, server, Host};
use wheelhouse_tables_http::ServedLink;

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

/// What a list's page, the buttons under its item and a summary of it read
/// each frame.
fn list_frame(host: &mut Host) {
    frame(host);
    host.table.settling();
    host.table.poll_selection(&mut host.grid);
    host.table.tab(&host.grid);
    let _ = (host.table.acts().buttons.len(), host.table.lines(1..4).len(), host.table.total());
}

#[test]
fn an_idle_frame_of_a_list_and_what_can_be_done_with_its_item_allocates_nothing() {
    let fake = server(convoys());
    let url = format!(
        "{}/tables/convoys?namespace=flotilla&rows=list&tab=status.phase:All:&tab=status.phase:Running:Running",
        fake.url().unwrap()
    );
    let mut host = Host::open_link(&ServedLink::parse(&url).unwrap());
    host.focus_first();
    host.until("its item's verbs", |host| {
        host.table.poll_selection(&mut host.grid);
        !host.table.acts().acts.is_empty()
    });
    fake.push(Step::Upsert { table: "convoys".into(), row: convoy("a", "Running", "Settled") });
    host.until("the settling change", |host| {
        host.table.poll_selection(&mut host.grid);
        host.table.selected().is_some_and(|item| item.text.contains("Settled"))
    });
    for _ in 0..3 {
        list_frame(&mut host);
    }
    let idle: Vec<u64> = (0..200).map(|_| allocations(|| list_frame(&mut host))).collect();
    assert!(idle.iter().all(|&n| n == 0), "an idle frame allocated: {idle:?}");
    let before = host.table.revision();
    fake.push(Step::Upsert { table: "convoys".into(), row: convoy("a", "another phase", "") });
    let busy = loop {
        host.wait();
        let cost = allocations(|| list_frame(&mut host));
        if host.table.revision() != before {
            break cost;
        }
    };
    eprintln!("a list: idle frames 0 allocations, one that took in a row {busy}");
    let after = (0..20).map(|_| allocations(|| list_frame(&mut host))).max();
    assert_eq!(after, Some(0), "a changed row costs one frame");
}

#[test]
fn an_idle_frame_of_a_message_box_allocates_nothing() {
    let schema = json!({"fields": [
        {"name": "address", "type": "string"},
        {"name": "to", "type": "string", "whereOperators": ["=="]},
        {"name": "state", "type": "string", "whereOperators": ["=="], "sortable": true},
        {"name": "at", "type": "datetime", "sortable": true},
    ], "primaryKey": ["address"]});
    let empty = FakeTable::new("inbox", Schema::from_json(&schema).unwrap());
    let fake = crewed(empty, vec![hand("ann", Some("ship.hail"))]);
    let mut host = inbox_of(&fake, "ann");
    let message_frame = |host: &mut Host| {
        list_frame(host);
        let _ = (host.table.message().is_some(), host.table.sending());
    };
    let offered = |host: &mut Host, offered: bool| host.until("the box", |h| h.table.message().is_some() == offered);
    offered(&mut host, true);
    let hail = |message| Step::Upsert { table: "crew".into(), row: hand("ann", message) };
    fake.push(hail(None));
    offered(&mut host, false);
    fake.push(hail(Some("ship.hail")));
    let busy = loop {
        host.wait();
        let cost = allocations(|| message_frame(&mut host));
        if host.table.message().is_some() {
            break cost;
        }
    };
    // The list and the box are read apart, so what opening the inbox brings can
    // still come among these. A run it misses costs nothing; were an idle frame
    // to allocate, every run would.
    let runs: Vec<_> = (0..10).map(|_| (0..200).map(|_| allocations(|| message_frame(&mut host))).sum::<u64>()).collect();
    eprintln!("a message box: 200 idle frames {:?} allocations, one that took in whom it is for {busy}", runs.iter().min());
    assert!(runs.contains(&0), "in each run of 200 frames: {runs:?}");
}
