//! Fingers through the C ABI (AGENTS.md, "Allocation"): neither a busy
//! gesture nor an idle frame allocates. Counted by this test binary's global
//! allocator, on the measuring thread.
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

const CONTENT: WheelhouseTouchUnder = WheelhouseTouchUnder { moves_x: 0, moves_y: 0, x: 0.0, y: 0.0 };

#[test]
fn neither_gestures_nor_idle_frames_allocate() {
    unsafe {
        let t = wheelhouse_touch_create();
        let mut acts = 0;
        let mut now = 0;
        let gestures = allocations(|| {
            for finger in 1..=10 {
                acts += wheelhouse_touch_finger(t, WHEELHOUSE_TOUCH_BEGIN, finger, 50.0 * finger as f32, 0.0, CONTENT, 0, now).count;
            }
            for finger in 1..=10 {
                now += 1000;
                acts += wheelhouse_touch_finger(t, WHEELHOUSE_TOUCH_MOVE, finger, 40.0 * finger as f32, 9.0, CONTENT, 0, now).count;
                acts += wheelhouse_touch_finger(t, WHEELHOUSE_TOUCH_END, finger, 40.0 * finger as f32, 9.0, CONTENT, 0, now).count;
            }
            for i in 0..100 {
                now += 8000;
                let phase = if i == 0 { WHEELHOUSE_TOUCH_BEGIN } else { WHEELHOUSE_TOUCH_MOVE };
                acts += wheelhouse_touch_finger(t, phase, 1, 0.0, 9.0 * i as f32, CONTENT, 0, now).count;
                acts += wheelhouse_touch_frame(t, now).count;
            }
            acts += wheelhouse_touch_finger(t, WHEELHOUSE_TOUCH_END, 1, 0.0, 891.0, CONTENT, 0, now).count;
            while wheelhouse_touch_due_us(t, now) != 0 {
                now += 8000;
                acts += wheelhouse_touch_frame(t, now).count;
            }
        });
        assert!(acts > 100, "{acts}");
        let idle = allocations(|| assert_eq!(wheelhouse_touch_frame(t, now + 8000).count, 0));
        assert_eq!((gestures, idle), (0, 0));
        wheelhouse_touch_free(t);
    }
}
