//! A level's view menu, asked every frame while it is open (AGENTS.md,
//! "Allocation"): with nothing changed it allocates nothing, and a frame that
//! chooses one of its items, or activates a level's summary, allocates the
//! same however many came before.
//! Counted by this test binary's global allocator, on the measuring thread.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ptr,
};

use wheelhouse_core::{EntityRef, PlacementKey};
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

/// The daily driver over the fixture's facts.
unsafe fn sidebar() -> *mut WheelhouseCore {
    let mut error = ptr::null_mut();
    let h = wheelhouse_create(CONFIG.as_ptr(), CONFIG.len(), &mut error);
    assert!(error.is_null() && !h.is_null());
    for line in FACTS.lines().filter(|line| !line.trim().is_empty()) {
        assert_eq!(wheelhouse_apply_patch_json(h, 100, text("fixture"), text(line), &mut error), 1);
    }
    h
}

/// One frame of an open menu: its items, read as C draws them.
unsafe fn frame(h: *mut WheelhouseCore, key: &str) -> usize {
    let mut error = ptr::null_mut();
    let count = wheelhouse_level_menu(h, text(key), &mut error);
    assert!(error.is_null());
    let mut checked = 0;
    for i in 0..count {
        let mut item = std::mem::MaybeUninit::uninit();
        assert_eq!(wheelhouse_level_menu_item(h, i, item.as_mut_ptr()), 1);
        checked += item.assume_init().checked as usize;
    }
    count + checked
}

fn project() -> String {
    PlacementKey::Subject(EntityRef::new("fixture", "project", "project:p")).encode()
}

#[test]
fn an_open_menus_idle_frame_allocates_nothing() {
    unsafe {
        let h = sidebar();
        let key = project();
        assert!(frame(h, &key) > 0, "the project's level offers a menu");
        let idle = allocations(|| {
            for _ in 0..1000 {
                std::hint::black_box(frame(h, &key));
            }
        });
        eprintln!("1000 idle frames of an open level menu: {idle} allocations");
        assert_eq!(idle, 0);
        wheelhouse_destroy(h);
    }
}

#[test]
fn a_choosing_frame_allocates_the_same_however_many_came_before() {
    unsafe {
        let h = sidebar();
        let key = project();
        frame(h, &key);
        let mut per_frame = vec![];
        for _ in 0..200 {
            per_frame.push(allocations(|| {
                // Show finished, on then off: the menu is read again after.
                assert_eq!(wheelhouse_level_menu_choose(h, 0, ptr::null_mut(), ptr::null_mut()), WHEELHOUSE_INTENT_ACCEPTED);
                std::hint::black_box(frame(h, &key));
            }));
        }
        let (min, max) = (per_frame.iter().min().unwrap(), per_frame.iter().max().unwrap());
        eprintln!("a choosing frame: {min} to {max} allocations over {} frames", per_frame.len());
        let settled = &per_frame[10..];
        assert_eq!(settled[..settled.len() / 2].iter().max(), settled[settled.len() / 2..].iter().max(), "{per_frame:?}");
        wheelhouse_destroy(h);
    }
}

/// A frame activating the project's "finished" summary (sidebar-rules.md,
/// decision 12), then reading the sidebar again as C does.
unsafe fn activate_summary(h: *mut WheelhouseCore, key: &str) {
    let mut intent: IntentView = std::mem::zeroed();
    intent.kind = WHEELHOUSE_INTENT_ACTIVATE_PLACEMENT;
    intent.key = text(key);
    let mut error = ptr::null_mut();
    assert_eq!(wheelhouse_apply_intent(h, &intent, ptr::null_mut(), &mut error), WHEELHOUSE_INTENT_ACCEPTED);
    let snapshot = wheelhouse_snapshot_acquire(h, &mut error);
    assert!(error.is_null() && !snapshot.is_null());
    std::hint::black_box(wheelhouse_snapshot_node_count(snapshot));
    wheelhouse_snapshot_release(snapshot);
}

#[test]
fn a_summarys_frame_allocates_the_same_however_many_came_before() {
    unsafe {
        let h = sidebar();
        let key = PlacementKey::Summary { parent: EntityRef::new("fixture", "project", "project:p"), name: "finished".into() }.encode();
        let mut per_frame = vec![];
        for _ in 0..200 {
            // Shown, then hidden again: its key is the same both ways.
            per_frame.push(allocations(|| activate_summary(h, &key)));
        }
        let (min, max) = (per_frame.iter().min().unwrap(), per_frame.iter().max().unwrap());
        eprintln!("a summary's frame: {min} to {max} allocations over {} frames", per_frame.len());
        let settled = &per_frame[10..];
        assert_eq!(settled[..settled.len() / 2].iter().max(), settled[settled.len() / 2..].iter().max(), "{per_frame:?}");
        wheelhouse_destroy(h);
    }
}
