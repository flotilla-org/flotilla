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
fn builtin_presentations_use_the_same_book_and_editor() {
    unsafe {
        let (h, current) = sidebar();
        update(h, current, 1.);
        let edit = |op, row| wheelhouse_presentation_edit(h, op, row, 0, text(""), 2., ptr::null_mut());
        assert_eq!(edit(WHEELHOUSE_PRESENTATION_DEFAULTS, 0), 1);
        assert_eq!(edit(WHEELHOUSE_PRESENTATION_SELECT, 2), 1);
        assert_eq!(edit(WHEELHOUSE_PRESENTATION_WORKSPACES, 0), 1);
        assert_eq!(edit(WHEELHOUSE_PRESENTATION_RESUME, 0), 1);
        let mut row = std::mem::MaybeUninit::uninit();
        assert_eq!(wheelhouse_presentation_row(h, usize::MAX, 0, row.as_mut_ptr()), 1);
        assert_eq!(row.assume_init().count, 2);
        wheelhouse_destroy(h);
    }
}

#[test]
fn nested_presentation_reads_are_idle() {
    unsafe {
        let (h, current) = sidebar();
        let mut error = ptr::null_mut();
        update(h, current, 1.0);
        wheelhouse_overview_set_view_mode(h, WHEELHOUSE_OVERVIEW_GRID, 2.0, &mut error);
        let busy = allocations(|| {
            assert_eq!(wheelhouse_presentation_edit(h, WHEELHOUSE_PRESENTATION_DEFAULTS, 0, 0, text(""), 3.0, &mut error), 1)
        });
        let mut row = std::mem::MaybeUninit::uninit();
        let mut style = std::mem::MaybeUninit::uninit();
        let mut caption = std::mem::MaybeUninit::uninit();
        let mut inputs = std::mem::MaybeUninit::uninit();
        let load = allocations(|| assert_eq!(wheelhouse_spatial_prepare(h, 0, inputs.as_mut_ptr()), 1));
        let first = inputs.assume_init_ref().revision;
        assert!(inputs.assume_init_ref().tile_count > 0);
        eprintln!("spatial projection allocations {load}");
        let mut pose = std::mem::MaybeUninit::uninit();
        let pick = wheelhouse_core::overview::navigation::SpatialPick { generation: 1, group: 2, cluster: 3, item: 4 };
        let busy_camera = allocations(|| {
            for i in 0..1000 {
                assert_ne!(wheelhouse_spatial_camera(h, 1, 0, i as f64, 1, pose.as_mut_ptr()), 0);
                assert_eq!(wheelhouse_spatial_begin_pick(h, pick), 1);
                assert_eq!(wheelhouse_spatial_drag(h, 10., 5., 1200., 900.), 1);
                assert_eq!(wheelhouse_spatial_finish_pick(h, pick), 0);
            }
        });
        eprintln!("1000 spatial gestures {busy_camera} allocations");
        assert_eq!(busy_camera, 0);
        let quiet = allocations(|| {
            for _ in 0..1000 {
                assert_eq!(wheelhouse_presentation_row(h, 0, 0, row.as_mut_ptr()), 1);
                assert_eq!(wheelhouse_presentation_style(h, style.as_mut_ptr()), 1);
                for index in 0..style.assume_init_ref().count {
                    assert_ne!(wheelhouse_presentation_name(h, index, ptr::null_mut()).len, 0);
                }
                wheelhouse_presentation_caption(h, 0, caption.as_mut_ptr());
                assert_eq!(wheelhouse_spatial_prepare(h, 0, inputs.as_mut_ptr()), 1);
                assert_eq!(inputs.assume_init_ref().revision, first);
                assert_eq!(wheelhouse_spatial_camera(h, 1, 0, 1000., 1, pose.as_mut_ptr()), 1);
                wheelhouse_presentation_json(h);
            }
        });
        eprintln!("nested load {busy}, 1000 reads {quiet}");
        assert_eq!(quiet, 0);
        assert!(busy > 0);
        wheelhouse_destroy(h);
    }
}

#[cfg(feature = "prism")]
#[test]
fn projected_workspace_targets_allocate_nothing_during_motion() {
    measure_projection(false);
}

#[cfg(feature = "prism")]
#[test]
fn nested_workspace_targets_allocate_nothing_during_motion() {
    measure_projection(true);
}

#[cfg(feature = "prism")]
fn measure_projection(nested: bool) {
    use std::mem::MaybeUninit;
    unsafe {
        let (h, current) = sidebar();
        let mut error = ptr::null_mut();
        update(h, current, 1.);
        assert_eq!(wheelhouse_overview_open(h, 2., &mut error), 1);
        if nested {
            assert_eq!(wheelhouse_overview_zoom_group(h, 0, 3000., &mut error), 1);
        }
        let frame = wheelhouse_overview_frame(h, 5000., &mut error);
        assert!(!frame.is_null() && (*frame).tile_count > 0);
        let mut panels = vec![WheelhousePanel::default(); (*frame).group_count.max((*frame).cluster_count)];
        let mut targets = vec![WheelhouseOverviewRect { x0: 0., y0: 0., x1: 0., y1: 0. }; (*frame).tile_count];
        let mut previews = vec![0u8; targets.len()];
        let mut projection = MaybeUninit::uninit();
        let mut cursor = WheelhouseOverviewCursor::default();
        for moving in [false, true] {
            let mut visible = 0;
            let count = allocations(|| {
                for i in 0..1000 {
                    let (mode, yaw) = if moving { (1 + i % 2, (i as f32 * 0.01).sin()) } else { (1, 0.) };
                    assert_eq!(
                        wheelhouse_project_panels(
                            frame,
                            u32::from(nested),
                            mode,
                            1.6,
                            yaw,
                            0.,
                            1.,
                            panels.as_mut_ptr(),
                            panels.len(),
                            projection.as_mut_ptr()
                        ),
                        1
                    );
                    assert_eq!(
                        wheelhouse_panel_targets(frame, projection.as_ptr(), panels.as_ptr(), targets.as_mut_ptr(), targets.len()),
                        1
                    );
                    assert_eq!(
                        wheelhouse_panel_previews(frame, projection.as_ptr(), panels.as_ptr(), previews.as_mut_ptr(), previews.len()),
                        1
                    );
                    for (target, &demand) in targets.iter().zip(&previews) {
                        if target.x1 > target.x0 {
                            assert_eq!(demand, 1);
                        }
                    }
                    let dx = if i % 2 == 0 { 1 } else { -1 };
                    wheelhouse_overview_focus(frame, targets.as_ptr(), targets.len(), &mut cursor, 1.6, dx, 0);
                    visible += targets.iter().filter(|r| r.x1 > r.x0).count();
                }
            });
            if nested {
                assert_eq!(projection.assume_init_ref().uses_clusters, 1);
            }
            assert!(visible > 0);
            assert_eq!(count, 0);
        }
        use wheelhouse_ffi::overview::chart::*;
        let mut chart = ptr::null_mut();
        let mut mesh = MaybeUninit::uninit();
        assert_eq!(
            wheelhouse_project_panels(
                frame,
                u32::from(nested),
                2,
                1.6,
                0.,
                0.,
                1.,
                panels.as_mut_ptr(),
                panels.len(),
                projection.as_mut_ptr()
            ),
            1
        );
        assert_eq!(wheelhouse_chart_prepare(&mut chart, frame, projection.as_ptr(), panels.as_mut_ptr(), mesh.as_mut_ptr()), 1);
        let revision = mesh.assume_init_ref().revision;
        let visibility: Vec<_> = panels.iter().map(|panel| panel.visible).collect();
        let count = projection.assume_init_ref().count;
        assert!(count > 0);
        assert_eq!(
            allocations(|| {
                for _ in 0..1000 {
                    for panel in &mut panels[..count] {
                        panel.visible = 2;
                    }
                    assert_eq!(wheelhouse_chart_prepare(&mut chart, frame, projection.as_ptr(), panels.as_mut_ptr(), mesh.as_mut_ptr()), 1);
                    let mut transform = [0.; 16];
                    for (i, panel) in panels[..count].iter().enumerate() {
                        let [l, t, r, b] = panel.bounds;
                        if wheelhouse_chart_mount(chart, i, (l + r) * 0.5, (t + b) * 0.5, transform.as_mut_ptr()) != 0 {
                            assert!(transform[15] > 0.);
                        }
                    }
                    assert_eq!(mesh.assume_init_ref().revision, revision);
                    assert!(panels.iter().map(|panel| panel.visible).eq(visibility.iter().copied()));
                }
            }),
            0
        );
        wheelhouse_chart_free(chart);
        wheelhouse_overview_frame_free(frame);
        wheelhouse_destroy(h);
    }
}

#[test]
fn mark_focus_tracks_occurrences_without_allocations() {
    let left = WheelhouseOverviewRect { x0: 0.1, y0: 0.4, x1: 0.3, y1: 0.6 };
    let right = WheelhouseOverviewRect { x0: 0.6, x1: 0.7, ..left };
    let a = WheelhouseOverviewCursor { group: 4, cluster: 2, item: 7, active: 1 };
    let b = WheelhouseOverviewCursor { cluster: 5, ..a };
    let mut cursor = WheelhouseOverviewCursor::default();
    let mut step = |keys: [WheelhouseOverviewCursor; 2], dx| unsafe {
        wheelhouse_overview_mark_focus(keys.as_ptr(), [left, right].as_ptr(), 2, &mut cursor, 1.6, dx, 0)
    };
    assert_eq!(step([a, b], 0), usize::MAX);
    assert_eq!(step([a, b], 1), 1);
    assert_eq!(step([b, a], 0), 0);
    assert_eq!(step([b, a], 1), 1);
    assert_eq!(step([b, WheelhouseOverviewCursor { group: 8, ..a }], 0), usize::MAX);
    assert_eq!(step([a, b], 1), 1);
    for moving in [false, true] {
        assert_eq!(
            allocations(|| {
                for i in 0..1000 {
                    let dx = if moving {
                        if i % 2 == 0 {
                            -1
                        } else {
                            1
                        }
                    } else {
                        0
                    };
                    assert_ne!(step([a, b], dx), usize::MAX);
                }
            }),
            0
        );
    }
}

#[test]
fn profile_picker_caches_only_choices_the_editor_can_reopen() {
    let book = text(
        r#"{
        "selected":0,
        "presentations":[{"name":"Overview","levels":[{"by":"project","profile":"Grid"}],"members":"Rows"}],
        "catalog":{"order":{},"defaults":{},"defs":{
            "groups":{"shared":{"Future":{"layout":"unknown"},"Grid":{"layout":"grid"}}},
            "members":{"shared":{"Future":{"layout":"unknown"},"Rows":{"layout":"rows"}}}
        }}
    }"#,
    );
    unsafe {
        let (h, current) = sidebar();
        update(h, current, 1.0);
        let mut error = ptr::null_mut();
        assert_eq!(wheelhouse_presentation_edit(h, WHEELHOUSE_PRESENTATION_LOAD, 0, 0, book, 2.0, &mut error), 1);
        let idle = allocations(|| {
            for _ in 0..1000 {
                for (level, name) in [(0, "Grid"), (1, "Rows")] {
                    let first = wheelhouse_presentation_choice(h, level, 0);
                    assert_eq!(first.len, name.len());
                    assert_eq!(std::slice::from_raw_parts(first.data, first.len), name.as_bytes());
                    assert_eq!(wheelhouse_presentation_choice(h, level, 1).len, 0);
                }
            }
        });
        assert_eq!(idle, 0);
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

#[test]
fn projected_rows_only_decode_on_a_new_revision() {
    unsafe {
        let (h, current) = sidebar();
        let rows = [
            text(r#"[false,{"id":"a","kind":"task","status":"ready","hosts":[],"spend":1,"prs":0}]"#),
            text(r#"[true,{"id":"b","kind":"task","status":"late","hosts":[],"spend":2,"prs":1}]"#),
        ];
        let mut source =
            WheelhouseOverviewRows { revision: 1, provider: text("work"), section: text("Tasks"), rows: rows.as_ptr(), len: rows.len() };
        let apply =
            |source: &WheelhouseOverviewRows| wheelhouse_overview_update_rows(h, current.into(), 1.6, 100., 0, source, ptr::null_mut());
        let busy = allocations(|| assert_eq!(apply(&source), 1));
        let idle = allocations(|| {
            for _ in 0..1000 {
                assert_eq!(apply(&source), 1);
            }
        });
        eprintln!("display rows, first update {busy}, 1000 idle updates {idle}");
        assert!(busy > 0);
        assert_eq!(idle, 0);
        source.revision = 2;
        source.len = 1;
        assert_eq!(apply(&source), 0);
        source.len = 2;
        assert_eq!(apply(&source), 1);
        // Display facts change the label and subject, but the original
        // workspace must still receive the activation.
        let frame = wheelhouse_overview_frame(h, 150., ptr::null_mut());
        assert!(!frame.is_null());
        assert_eq!((*frame).tile_count, 2);
        assert_eq!((*frame).group_count, 2);
        let tiles = std::slice::from_raw_parts((*frame).tiles, 2);
        let second = tiles.iter().find(|t| t.workspace_id.bytes == [2; 16]).unwrap().item_id;
        wheelhouse_overview_frame_free(frame);
        wheelhouse_effects_release(wheelhouse_effects_take(h, ptr::null_mut()));
        assert_eq!(wheelhouse_overview_activate(h, second, 160., ptr::null_mut()), 1);
        let effects = wheelhouse_effects_take(h, ptr::null_mut());
        assert_eq!(wheelhouse_effects_count(effects), 1);
        let mut effect = std::mem::MaybeUninit::uninit();
        assert_eq!(wheelhouse_effects_get(effects, 0, effect.as_mut_ptr()), 1);
        let effect = effect.assume_init();
        assert_eq!(effect.kind, WHEELHOUSE_EFFECT_FOCUS);
        assert_eq!(effect.workspace_id.bytes, [2; 16]);
        wheelhouse_effects_release(effects);
        update(h, current, 200.);
        wheelhouse_destroy(h);
    }
}
