//! The picker's per-frame calls through the C ABI (AGENTS.md, "Allocation";
//! flotilla#4962): its entry, and whether its workspace started a convoy,
//! allocate nothing. The tables crate's picker_allocations counts a
//! waiting picker's frames, which need a start.
//! Counted by this test binary's global allocator, on the measuring thread.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    mem::MaybeUninit,
    ptr,
};

use wheelhouse_ffi::picker::*;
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

const CONFIG: &str = include_str!("../../../data/sidebar/daily-driver.kdl");

#[test]
fn a_pickers_frame_allocates_nothing() {
    unsafe {
        let mut error = ptr::null_mut();
        let h = wheelhouse_create(CONFIG.as_ptr(), CONFIG.len(), &mut error);
        assert!(error.is_null() && !h.is_null());
        let workspace = WorkspaceIdView { bytes: [7; 16] };
        let frame = || {
            let mut entry = MaybeUninit::<PickerEntryView>::zeroed();
            assert_eq!(wheelhouse_picker_entry(2, entry.as_mut_ptr()), 1);
            let mut convoy = MaybeUninit::<Text>::zeroed();
            assert_eq!(wheelhouse_picker_started_convoy(h, workspace, convoy.as_mut_ptr()), 0);
            assert_eq!(wheelhouse_picker_started_published(h, workspace), 0);
            assert_eq!(wheelhouse_picker_start_refusal(h, workspace, convoy.as_mut_ptr()), 0);
        };
        // The entries are built on first ask, once.
        frame();
        let frames: Vec<u64> = (0..200).map(|_| allocations(frame)).collect();
        eprintln!("a picker's frame through the C ABI: {:?} allocations at most", frames.iter().max());
        assert!(frames.iter().all(|&n| n == 0), "a picker's frame allocated: {frames:?}");
        wheelhouse_destroy(h);
    }
}
