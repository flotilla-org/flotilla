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

/// 1000 idle frames' allocations, after two to settle.
unsafe fn idle(h: *mut WheelhouseCore, current: WorkspaceId, from: f64) -> u64 {
    update(h, current, from);
    update(h, current, from + 10_000.0);
    allocations(|| {
        for i in 0..1000 {
            update(h, current, from + 10_000.0 + f64::from(i));
        }
    })
}

#[test]
fn an_idle_overview_update_allocates_nothing() {
    unsafe {
        let (h, current) = sidebar();
        let mut error = ptr::null_mut();
        let open = idle(h, current, 0.0);
        assert_eq!(wheelhouse_overview_open(h, 30_000.0, &mut error), 1);
        let overview = idle(h, current, 30_000.0);
        assert_eq!(wheelhouse_overview_zoom_group(h, 0, 60_000.0, &mut error), 1);
        let group = idle(h, current, 60_000.0);
        // A busy frame, for comparison: the sidebar changed, so the overview
        // reads it again and rebuilds.
        let workspaces = [WorkspaceInput { id: current.into(), position: 0, name: text("one"), selected: 1 }];
        assert_eq!(wheelhouse_observe(h, workspaces.as_ptr(), 1, ptr::null(), 0, &mut error), 1);
        let busy = allocations(|| update(h, current, 90_000.0));
        eprintln!("1000 idle overview updates: {open} open, {overview} in the overview, {group} on a group; one busy update: {busy}");
        assert_eq!((open, overview, group), (0, 0, 0));
        assert!(busy > 0, "the busy frame rebuilt");
        wheelhouse_destroy(h);
    }
}

#[test]
fn navigate_the_host_frame_without_a_renderer() {
    use std::mem::MaybeUninit;
    use wheelhouse_core::overview::navigation::{SpatialPick, SpatialPose};

    unsafe {
        let (h, current) = sidebar();
        let mut error = ptr::null_mut();
        idle(h, current, 0.);
        assert_eq!(wheelhouse_overview_open(h, 30_000., &mut error), 1);
        idle(h, current, 30_000.);
        let frame = wheelhouse_overview_frame(h, 42_000., &mut error);
        assert!(!frame.is_null());
        assert_eq!((*frame).tile_count, 2);
        let mut inputs = MaybeUninit::uninit();
        let mut pose = SpatialPose::default();
        assert_eq!(wheelhouse_spatial_camera(h, 1, 0, 42_000., 0, &mut pose), 0);
        let busy = allocations(|| assert_eq!(wheelhouse_spatial_prepare(h, 0, inputs.as_mut_ptr()), 1));
        let mut inputs = inputs.assume_init();
        assert_eq!(inputs.revision, (*frame).content_version);
        assert_eq!(inputs.tile_count, 2);
        let mut cursor = WheelhouseOverviewCursor::default();
        let mut rects =
            [WheelhouseOverviewRect { x0: 0., y0: 0., x1: 0.4, y1: 0.8 }, WheelhouseOverviewRect { x0: 0.6, y0: 0., x1: 1., y1: 0.8 }];
        assert_eq!(wheelhouse_overview_focus(frame, rects.as_ptr(), 2, &mut cursor, 1.6, 1, 0), 1);
        let pick = SpatialPick { generation: 3, group: cursor.group, cluster: cursor.cluster, item: cursor.item };
        assert_eq!(pick.item, (*(*frame).tiles.add(1)).item_id);
        let mut dest = WheelhouseDestination::default();
        let resolve =
            |rev, dest: &mut WheelhouseDestination| wheelhouse_spatial_activate(h, rev, 0, pick.group, pick.cluster, pick.item, dest);
        assert_eq!(resolve(inputs.revision, &mut dest), 0);
        assert_eq!(wheelhouse_spatial_camera(h, 1, pick.group, 42_000., 0, &mut pose), 1);
        assert_eq!(resolve(inputs.revision + 1, &mut dest), 0);
        assert_eq!(wheelhouse_spatial_begin_pick(h, pick), 1);
        assert_eq!(wheelhouse_spatial_finish_pick(h, SpatialPick { generation: 4, ..pick }), 0);
        assert_eq!(wheelhouse_spatial_begin_pick(h, pick), 1);
        assert_eq!(wheelhouse_spatial_drag(h, 20., 0., 800., 600.), 1);
        assert_eq!(wheelhouse_spatial_finish_pick(h, pick), 0);
        assert_eq!(wheelhouse_spatial_begin_pick(h, pick), 1);
        assert_eq!(wheelhouse_spatial_finish_pick(h, pick), 1);
        assert_eq!(resolve(inputs.revision, &mut dest), 1);
        assert_eq!(dest.branch, pick.cluster);
        assert_eq!(resolve(inputs.revision, &mut dest), 1);
        assert_eq!(dest.item, pick.item);
        assert_eq!(wheelhouse_spatial_up(h, &mut pose), 1);
        assert_eq!(pose.branch, 0);
        rects[1].x1 = 1.1;
        assert_eq!(wheelhouse_overview_focus(frame, rects.as_ptr(), 2, &mut cursor, 1.6, 0, 0), usize::MAX);
        assert_eq!(cursor.active, 0);
        let steady = allocations(|| {
            for i in 0..1000 {
                assert_eq!(wheelhouse_spatial_prepare(h, 0, &mut inputs), 1);
                assert_eq!(wheelhouse_spatial_camera(h, 1, pick.group, 43_000. + f64::from(i), 0, &mut pose), 1);
                assert_eq!(wheelhouse_overview_focus(frame, rects.as_ptr(), 2, &mut cursor, 1.6, -1, 0), 0);
            }
        });
        eprintln!("navigation adapter first prepare {busy}, 1000 prepared camera and focus reads {steady}");
        assert!(busy > 0);
        assert_eq!(steady, 0);
        wheelhouse_overview_frame_free(frame);
        wheelhouse_destroy(h);
    }
}
