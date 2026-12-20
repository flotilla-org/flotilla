//! The overview's update, called every frame (AGENTS.md, "Allocation"):
//! with the sidebar and its subjects unchanged, it allocates nothing, and
//! reads neither again.
//! Counted by this test binary's global allocator, on the measuring thread.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ptr,
};

use wheelhouse_core::WorkspaceId;
use wheelhouse_ffi::*;

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        System.alloc_zeroed(layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        System.realloc(ptr, layout, size)
    }
}

fn count() {
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = COUNT.try_with(|n| n.set(n.get() + 1));
        }
    });
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations(f: impl FnOnce()) -> u64 {
    COUNT.with(|n| n.set(0));
    COUNTING.with(|on| on.set(true));
    f();
    COUNTING.with(|on| on.set(false));
    COUNT.with(Cell::get)
}

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

const CONFIG: &str = include_str!("../../../data/sidebar/daily-driver.kdl");
const FACTS: &str = include_str!("../../../data/sidebar/fixture.jsonl");

/// The daily driver over the fixture's facts, with two workspaces open.
unsafe fn sidebar() -> (*mut WheelhouseCore, WorkspaceId) {
    let mut error = ptr::null_mut();
    let h = wheelhouse_create(CONFIG.as_ptr(), CONFIG.len(), &mut error);
    assert!(error.is_null() && !h.is_null());
    for line in FACTS.lines().filter(|line| !line.trim().is_empty()) {
        assert_eq!(wheelhouse_apply_patch_json(h, 100, text("fixture"), text(line), &mut error), 1);
    }
    let (first, second) = (WorkspaceId::from_bytes([1; 16]), WorkspaceId::from_bytes([2; 16]));
    let workspaces = [
        WorkspaceInput { id: first.into(), position: 0, name: text("one"), selected: 1 },
        WorkspaceInput { id: second.into(), position: 1, name: text("two"), selected: 0 },
    ];
    assert_eq!(wheelhouse_observe(h, workspaces.as_ptr(), 2, ptr::null(), 0, &mut error), 1);
    (h, first)
}

/// One idle overview frame: an update with nothing changed, as C calls it
/// every frame.
unsafe fn update(h: *mut WheelhouseCore, current: WorkspaceId, now: f64) {
    let mut error = ptr::null_mut();
    assert_eq!(wheelhouse_overview_update(h, current.into(), 1.6, now, 1, &mut error), 1);
}

#[test]
fn an_idle_overview_update_allocates_nothing() {
    unsafe {
        let (h, current) = sidebar();
        // Settle the first read of the sidebar and its subjects.
        update(h, current, 0.0);
        update(h, current, 10_000.0);
        let idle = allocations(|| {
            for i in 0..1000 {
                update(h, current, 10_000.0 + f64::from(i));
            }
        });
        eprintln!("1000 idle overview updates: {idle} allocations");
        assert_eq!(idle, 0);
        wheelhouse_destroy(h);
    }
}
