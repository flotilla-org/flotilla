//! Arrange mode's part of a frame (AGENTS.md, "Allocation"): settling the
//! mode and laying out bars allocates nothing, in the mode or out of it.
//! Counted by this test binary's global allocator, on the measuring thread.

use rigging_alloc::allocations;
use wheelhouse_ffi::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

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
