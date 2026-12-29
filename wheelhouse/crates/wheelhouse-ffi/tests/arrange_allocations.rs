//! Arrange mode's part of a frame (AGENTS.md, "Allocation"): settling the
//! mode and laying out bars allocates nothing, in the mode or out of it.
//! Counted by this test binary's global allocator, on the measuring thread.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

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

unsafe fn idle(a: *mut WheelhouseArrange) -> u64 {
    let shown = WheelhouseArrangeShown { workspace: 1, panel: 10, dragging: 0, now_us: 1 };
    wheelhouse_arrange_frame(a, shown);
    allocations(|| {
        for i in 0..1000 {
            wheelhouse_arrange_frame(a, WheelhouseArrangeShown { now_us: i, ..shown });
            assert_eq!(wheelhouse_arrange_offered(4, 1, 1), 31);
            let bar = wheelhouse_arrange_bar(WheelhouseArrangeRoom { length: i as f32, handle: 60.0, grip: 20.0, controls: [20.0; 5] });
            assert!(bar.handle >= 0.0);
        }
    })
}

#[test]
fn an_idle_frame_allocates_nothing_in_the_mode_or_out_of_it() {
    unsafe {
        let a = wheelhouse_arrange_create();
        let out = idle(a);
        wheelhouse_arrange_toggle(a);
        assert_eq!(wheelhouse_arrange_state(a).arranging, 1);
        let arranging = idle(a);
        assert_eq!(wheelhouse_arrange_state(a).arranging, 1);
        eprintln!("1000 idle Arrange frames: {out} out of the mode, {arranging} in it");
        assert_eq!((out, arranging), (0, 0));
        wheelhouse_arrange_free(a);
    }
}
