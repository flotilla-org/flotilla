//! The frame path's allocations (#564, #922, "Allocation"): an idle frame
//! allocates nothing in Rust, the input stamp included, and a changed
//! frame's allocations don't grow with the frame count. Counted by this test
//! binary's global allocator, on the measuring thread only, so tests running
//! beside it don't count.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::Arc,
};

use axum::http::StatusCode;
use tokio::sync::oneshot::Receiver;

use super::capture::{Asked, Readback, Shot, Taken};
use super::commands::{Host, Invocation, Refusal, Running};
use super::intents::{Applied, Intent};
use super::placement::{PLACEMENT_OVERLAY, PLACEMENT_PANEL, PLACEMENT_WINDOW};
use super::*;
use crate::{
    wheelhouse_ingress_automation_placement, wheelhouse_ingress_automation_stamp, wheelhouse_ingress_automation_wait,
    wheelhouse_ingress_automation_workspaces, AutomationIdParts, AutomationInputs, AutomationWindowInputs, PlacementNode, PlacementProps,
    Text, View, Wait, AUTOMATION_OWNER_WORKSPACE, PLACEMENT_ROOT, PLACEMENT_VISIBLE, READBACK_RGBA8, SLOT_WAIT_NONE, SLOT_WAIT_UNAVAILABLE,
};
use wheelhouse_core::{
    automation::{to_json, Bounds, Kind, Split},
    sidebar::{self, IntentReceipt},
    Sidebar,
};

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
    // At a thread's teardown the counters may be gone: nothing to count.
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = COUNT.try_with(|n| n.set(n.get() + 1));
        }
    });
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// How many allocations `f` makes on this thread.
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

/// A UI's frame as the C side gives it: `windows` windows, each with
/// `panels` panels of a workspace's, the first at `x`, and an overlay
/// listing a palette's 20 rows; its records on the stack as an arena would
/// hold them, handed over by the FFI call.
fn walk(out: &mut Build, windows: u8, panels: usize, x: f32) {
    let none = || text("");
    for w in 0..windows {
        // The records stand in for the UI's frame arena: not counted.
        let counting = COUNTING.with(|on| on.replace(false));
        let keys: Vec<String> = (0..20).map(|i| format!("command/command_{i}")).collect();
        let mut records = Vec::with_capacity(panels + 2);
        let items: Vec<Text> = keys.iter().map(|k| text(k)).collect();
        let overlay = PlacementProps {
            durable: 0,
            has_role: 0,
            role: 0,
            has_depth: 0,
            depth: 0,
            entity_provider: none(),
            entity_kind: none(),
            entity_id: none(),
            has_workspace: 0,
            workspace: [0; 16],
            has_query: 1,
            query: text("split"),
            items: items.as_ptr(),
            item_count: items.len(),
            has_screen: 0,
            screen_x: 0.0,
            screen_y: 0.0,
            scale: 0.0,
            placeholder: none(),
            placeholder_color: 0,
            has_expanded: 0,
            expanded: 0,
            item_names: std::ptr::null(),
            item_highlighted: 0,
        };
        let parts = |owner, number| AutomationIdParts {
            view: View { owner, id: [w + 1; 16], key: none(), previous: 0 },
            number,
            row: none(),
            other: [0; 16],
        };
        let record = |kind, id, parent, x0: f32| PlacementNode {
            kind,
            id,
            name: text("name"),
            parent,
            x0,
            y0: 0.0,
            x1: x0 + 10.0,
            y1: 10.0,
            state: PLACEMENT_VISIBLE,
            props: std::ptr::null(),
        };
        records.push(record(PLACEMENT_WINDOW, parts(0, 0), PLACEMENT_ROOT, 0.0));
        for p in 0..panels {
            records.push(record(PLACEMENT_PANEL, parts(AUTOMATION_OWNER_WORKSPACE, p as u64), 0, x + p as f32 * 10.0));
        }
        let mut query =
            record(PLACEMENT_OVERLAY, AutomationIdParts { view: View { key: text("query"), ..parts(0, 0).view }, ..parts(0, 0) }, 0, x);
        query.props = &overlay;
        records.push(query);
        COUNTING.with(|on| on.set(counting));
        unsafe { wheelhouse_ingress_automation_placement(out, records.as_ptr(), records.len(), 1) };
        COUNTING.with(|on| on.set(false));
        drop(records);
        drop(items);
        drop(keys);
        COUNTING.with(|on| on.set(counting));
    }
}

fn automation(streams: usize, placement: usize) -> Automation {
    extern "C" fn wake() {}
    let automation = Automation::new(wake);
    automation.streams.store(streams, SeqCst);
    automation.placement.store(placement, SeqCst);
    automation
}

// With no client asking, a frame's end does nothing: the UI isn't asked to
// build, and nothing is allocated.
#[test]
fn a_frame_nobody_asked_for_allocates_nothing() {
    let automation = automation(0, 0);
    let mut generation = Generation::default();
    let mut built = false;
    let n = allocations(|| {
        for _ in 0..100 {
            frame_end(
                &automation,
                &mut generation,
                AUTOMATION_FULL,
                false,
                || 0,
                |_, _| {
                    built = true;
                    true
                },
            );
        }
    });
    assert!(!built, "built with nobody asking");
    assert_eq!(n, 0);
}

/// A UI no client asked anything of.
struct Idle;

impl Host for Idle {
    fn invoke(&mut self, _: u64, _: &Invocation) -> Result<(), Refusal> {
        unreachable!("nothing was queued")
    }
    fn settle(&mut self, _: u64) -> Result<(), Refusal> {
        unreachable!("nothing ran")
    }
    fn apply(&mut self, _: u64, _: &Intent) -> Result<Applied, Refusal> {
        unreachable!("nothing was queued")
    }
}

// Nor does the commands' and intents' side, with nothing queued (#676).
#[test]
fn a_frame_with_nothing_queued_allocates_nothing() {
    let automation = automation(0, 0);
    let mut running = Running::default();
    // The first frame may allocate once: on macOS, std's Mutex makes its
    // pthread mutex on first lock.
    running.frame_end(&automation, AUTOMATION_FULL, 0, &mut Idle);
    let n = allocations(|| (0..1000).for_each(|_| running.frame_end(&automation, AUTOMATION_FULL, 0, &mut Idle)));
    eprintln!("allocations over 1000 frames with nothing queued: {n}");
    assert_eq!(n, 0);
}

// The Placement Tree's side of a frame, alone: with a stream open for it
// and nothing changing, it allocates nothing once its buffers have their
// room. The walk's records are copied into the reused buffer and compared,
// and no node, ID or event is made. The build carries no Semantic Tree
// (the next test but one has it). Three windows of 40 panels each.
#[test]
fn an_unchanged_placement_frame_allocates_nothing() {
    let automation = automation(1, 1);
    let mut generation = Generation::default();
    let frame = |generation: &mut Generation| {
        frame_end(
            &automation,
            generation,
            AUTOMATION_FULL,
            false,
            || 0,
            |_, out| {
                walk(out, 3, 40, 0.0);
                true
            },
        );
    };
    // Warming up: the first frames publish and size the buffers.
    allocations(|| (0..3).for_each(|_| frame(&mut generation)));
    let before = generation.generation;
    let n = allocations(|| (0..100).for_each(|_| frame(&mut generation)));
    eprintln!("allocations over 100 unchanged placement frames, Placement Tree alone: {n}");
    assert_eq!(generation.generation, before, "the generation moved without a change");
    assert_eq!(n, 0);
}

// A frame whose placement changed builds the tree again, but what it
// allocates doesn't grow with the frames before it: frame 200 allocates no
// more than frame 10. Every frame moves the panels.
#[test]
fn a_changed_frame_allocates_no_more_as_frames_go_by() {
    let automation = automation(1, 1);
    let mut generation = Generation::default();
    let mut counts = Vec::new();
    for f in 0..200 {
        let n = allocations(|| {
            frame_end(
                &automation,
                &mut generation,
                AUTOMATION_FULL,
                false,
                || 0,
                |_, out| {
                    walk(out, 3, 40, (f % 7) as f32);
                    true
                },
            );
        });
        counts.push(n);
    }
    eprintln!("allocations of changed placement frames 10 and 200: {} and {}", counts[9], counts[199]);
    assert!(counts[199] <= counts[9], "{counts:?}");
}

/// A Core with `n` workspaces of two panels each, as the fixture sidebar
/// imports them.
fn core(n: u8) -> Sidebar {
    let mut sidebar = Sidebar::new(include_str!("../../../../data/sidebar/fixture.kdl")).unwrap();
    for w in 0..n {
        let record = serde_json::json!({
            "subject": {"entity": {"provider": "p", "kind": "vessel", "id": format!("v{w}")}, "retained": []},
            "slots": {"baseline": null, "edits": {}, "name": format!("W{w}"), "mood": null, "departed": {},
                      "user": [{"key": "u:1", "spec": {"content": {"Local": {"Command": {"line": {"Shell": "top"}, "cwd": null}}}, "presentation": "terminal"}, "rebind": "Replace"},
                               {"key": "u:2", "spec": {"content": {"Local": {"Url": {"url": "wheelhouse:sessions"}}}, "presentation": "sessions"}, "rebind": "Replace"}]},
            "arrangement": {"owned": true, "doc": {"root": {"id": "1", "weight": 1.0, "node": {"Split": {"axis": "Row", "children": [
                {"id": "2", "weight": 2.0, "node": {"Tabs": {"tabs": ["u:1"], "selected": "u:1"}}},
                {"id": "3", "weight": 1.0, "node": {"Tabs": {"tabs": ["u:2"], "selected": null}}}]}}}},
                "placed": [], "soft": {}, "provider_changed": false},
            "resolutions": {},
        });
        let id = WorkspaceId::from_bytes([w + 1; 16]);
        sidebar.import_record(&format!("workspace/{id}"), &record.to_string()).unwrap();
    }
    sidebar
}

/// The input stamp as the app computes it each frame, for one window
/// showing `sidebar`'s first workspace: its Core's stamp and the UI's
/// counters, through the FFI call.
fn stamp(sidebar: &Sidebar) -> u64 {
    let window = AutomationWindowInputs { window: 1, has_core: 1, core_identity: 1, core: sidebar.semantic_stamp(), shown: 2 };
    let inputs = AutomationInputs { config: 7, arrangements: 3, terminals: 5, windows: &window, window_count: 1 };
    unsafe { wheelhouse_ingress_automation_stamp(&inputs) }
}

/// A frame as the app builds it for a stream wanting the Placement Tree:
/// the input stamp first; then, only when asked, the Core's Semantic Tree
/// as JSON (wheelhouse_semantic_workspaces), read by the ingress; and each
/// window's walk, three windows of 40 panels.
fn frame(automation: &Automation, generation: &mut Generation, sidebar: &Sidebar) {
    frame_end(
        automation,
        generation,
        AUTOMATION_FULL,
        false,
        || stamp(sidebar),
        |asked, out| {
            if asked.semantic {
                let json = to_json(&sidebar.semantic_workspaces());
                unsafe { wheelhouse_ingress_automation_workspaces(out, Text { data: json.as_ptr(), len: json.len() }) };
            }
            walk(out, 3, 40, 0.0);
            true
        },
    );
}

// With a stream open and nothing changing, a frame allocates nothing: the
// input stamp, the Core's included, doesn't move, so no Semantic Tree is
// built, and the walk is compared in its reused buffers. 3 and 20
// workspaces.
#[test]
fn an_idle_frame_with_the_semantic_tree_allocates_nothing() {
    for workspaces in [3, 20] {
        let automation = automation(1, 1);
        let sidebar = core(workspaces);
        let mut generation = Generation::default();
        allocations(|| (0..3).for_each(|_| frame(&automation, &mut generation, &sidebar)));
        let before = generation.generation;
        let n = allocations(|| (0..100).for_each(|_| frame(&automation, &mut generation, &sidebar)));
        eprintln!("allocations over 100 idle frames with the Semantic Tree ({workspaces} workspaces): {n}");
        assert_eq!(generation.generation, before, "the generation moved without a change");
        assert_eq!(n, 0);
    }
}

// Computing the stamp allocates nothing, in the Core or the ingress.
#[test]
fn the_stamp_allocates_nothing() {
    let sidebar = core(20);
    let mut stamps = 0;
    assert_eq!(allocations(|| (0..100).for_each(|_| stamps ^= stamp(&sidebar))), 0);
}

// A frame whose Semantic Tree changed builds it again, but what it
// allocates doesn't grow with the frames before it: frame 200 allocates no
// more than frame 10. Every frame renames a workspace, which moves its
// Core's stamp.
#[test]
fn a_changed_semantic_frame_allocates_no_more_as_frames_go_by() {
    let automation = automation(1, 1);
    let mut sidebar = core(3);
    let mut generation = Generation::default();
    let first = WorkspaceId::from_bytes([1; 16]);
    let mut counts = Vec::new();
    for f in 0..200 {
        let rename = sidebar::Intent::RenameWorkspace { workspace: first, name: Some(format!("W{}", f % 2)) };
        assert!(matches!(sidebar.apply_intent(rename), IntentReceipt::Accepted { .. }));
        let before = generation.generation;
        counts.push(allocations(|| frame(&automation, &mut generation, &sidebar)));
        assert_eq!(generation.generation, before + 1, "the rename wasn't a change");
    }
    eprintln!("allocations of changed Semantic Tree frames 10 and 200: {} and {}", counts[9], counts[199]);
    assert!(counts[199] <= counts[9], "{counts:?}");
}

// The UI asks this every frame, so it must not allocate whether or not a
// read waits; a read is pending until a frame serves its ticket.
#[test]
fn asking_whether_a_read_waits_allocates_nothing() {
    let automation = automation(0, 0);
    let idle = allocations(|| assert!(!automation.read_pending()));
    automation.requested.fetch_add(1, SeqCst);
    let waiting = allocations(|| assert!(automation.read_pending()));
    frame_end(&automation, &mut Generation::default(), AUTOMATION_FULL, false, || 0, |_, _| true);
    assert!(!automation.read_pending(), "a frame serves the ticket");
    eprintln!("allocations asking whether a read waits: {idle} idle, {waiting} waiting");
    assert_eq!((idle, waiting), (0, 0));
}

// The same frame with every View's wait (#916), as the observer gives one
// per Slot's View, one of each pair waiting with a placeholder's words. A
// wait costs a few allocations per View per built frame (its ID, its words,
// the map that joins it to its node), and nothing grows as frames go by. A
// frame nobody asked for doesn't build, so allocates none of it (above).
#[test]
fn an_idle_frame_with_waits_allocates_no_more_as_frames_go_by() {
    let automation = automation(1, 1);
    let sidebar = core(3);
    let keys = ["u:1", "u:2"];
    // The stamp moves every frame, so every frame builds (#922).
    let stamp = Cell::new(0);
    let frame = |generation: &mut Generation, waits: bool| {
        stamp.set(stamp.get() + 1);
        frame_end(
            &automation,
            generation,
            AUTOMATION_FULL,
            false,
            || stamp.get(),
            |_, out| {
                let json = to_json(&sidebar.semantic_workspaces());
                unsafe { wheelhouse_ingress_automation_workspaces(out, Text { data: json.as_ptr(), len: json.len() }) };
                for w in 0..3u8 {
                    for (i, key) in keys.iter().enumerate().filter(|_| waits) {
                        let wait = Wait {
                            view: View { owner: AUTOMATION_OWNER_WORKSPACE, id: [w + 1; 16], key: text(key), previous: 0 },
                            state: if i == 0 { SLOT_WAIT_NONE } else { SLOT_WAIT_UNAVAILABLE },
                            title: text(if i == 0 { "" } else { "This terminal can't attach yet" }),
                            detail: text(if i == 0 { "" } else { "It connects on its own once it does." }),
                        };
                        unsafe { wheelhouse_ingress_automation_wait(out, &wait) };
                    }
                }
                true
            },
        );
    };
    let mut without = Generation::default();
    allocations(|| (0..3).for_each(|_| frame(&mut without, false)));
    let bare = allocations(|| (0..100).for_each(|_| frame(&mut without, false)));
    let mut generation = Generation::default();
    allocations(|| (0..3).for_each(|_| frame(&mut generation, true)));
    let before = generation.generation;
    let first = allocations(|| (0..100).for_each(|_| frame(&mut generation, true)));
    let second = allocations(|| (0..100).for_each(|_| frame(&mut generation, true)));
    eprintln!("allocations over 100 idle frames, 3 workspaces of 2 Views: {bare} without waits; {first}, then {second}, with them");
    assert_eq!(generation.generation, before, "the generation moved without a change");
    assert!(second <= first, "{first} then {second}");
}

/// Queues an image of `id`, as `GET /v1/observed/image` does.
fn ask_image(automation: &Automation, id: &str) -> Receiver<Result<Shot, StatusCode>> {
    let params = capture::Params { id: Some(id.to_owned()), ..capture::Params::default() };
    capture::queue(automation, Asked::from_params(params).unwrap()).unwrap()
}

const IMAGE_WINDOW: &str = "window/01a26286-0118-7346-8498-3f6dbbae3a97";

fn image_window(side: i64) -> Vec<Node> {
    let mut window = Node::new(IMAGE_WINDOW.to_owned(), Kind::Window);
    window.bounds = Some(Bounds { x: 0, y: 0, width: side, height: side });
    vec![window]
}

// An idle frame's image side: nothing waits, so asking whether a read wants
// a frame, what to walk, and ending the frame allocate nothing. The pump
// asks the first on every pass, idle or not.
#[test]
fn a_frame_with_no_image_waiting_allocates_nothing() {
    let automation = automation(1, 1);
    let placement = image_window(100);
    let n = allocations(|| {
        for _ in 0..100 {
            assert!(!automation.read_pending());
            assert_eq!(capture::wanted(&automation), None);
            capture::frame_end(&automation, 1, Some(&placement), || unreachable!());
        }
    });
    assert_eq!(n, 0);
}

// A frame with an image waiting that can't be walked yet (its window's
// camera in a flight): asked for each frame, never located, it goes behind
// the others, and allocates nothing.
#[test]
fn a_frame_with_an_image_waiting_on_a_flight_allocates_nothing() {
    let automation = automation(1, 1);
    let placement = image_window(100);
    let _waiting = ask_image(&automation, IMAGE_WINDOW);
    capture::wanted(&automation);
    capture::frame_end(&automation, 1, Some(&placement), || unreachable!());
    let n = allocations(|| {
        for _ in 0..100 {
            assert!(automation.read_pending());
            assert!(capture::wanted(&automation).is_some());
            capture::frame_end(&automation, 1, Some(&placement), || unreachable!());
        }
    });
    eprintln!("allocations over 100 frames with an image waiting on a flight: {n}");
    assert_eq!(n, 0);
}

// A frame serving an image of a window that shows a workspace of `panels`
// panels, with the Semantic Tree published: the walk's panels are nested
// under their splits, per image. The tree itself is shared, not copied.
#[test]
fn a_frame_serving_an_image_nests_its_workspaces_panels_per_image() {
    const WORKSPACE: &str = "workspace/01a26286-0118-7346-8498-3f6dbbae3a98";
    let automation = automation(1, 1);
    let mut counts = Vec::new();
    for panels in [1_i64, 8, 32] {
        let mut semantic = Node::new(WORKSPACE.to_owned(), Kind::Workspace);
        let mut root = Node::new(format!("{WORKSPACE}/panel/0"), Kind::Panel);
        root.props.split = Some(Split::Row);
        root.props.weights = vec![1.0; panels as usize];
        let mut placement = image_window(64);
        let mut shown = Node::new(WORKSPACE.to_owned(), Kind::Workspace);
        shown.bounds = Some(Bounds { x: 0, y: 0, width: 64, height: 64 });
        for i in 1..=panels {
            root.children.push(Node::new(format!("{WORKSPACE}/panel/{i}"), Kind::Panel));
            let mut panel = Node::new(format!("{WORKSPACE}/panel/{i}"), Kind::Panel);
            panel.bounds = Some(Bounds { x: 0, y: 0, width: 1, height: 64 });
            shown.children.push(panel);
        }
        semantic.children.push(root);
        placement[0].children.push(shown);
        automation.published.send_replace(Arc::new(Published {
            generation: 1,
            tree: Some(Arc::new(vec![semantic])),
            ..Published::default()
        }));
        let data = vec![7_u8; 64 * 64 * 4];
        let mut frames = Vec::new();
        for _ in 0..2 {
            let mut answer = ask_image(&automation, IMAGE_WINDOW);
            let walk = placement.clone();
            frames.push(allocations(|| {
                assert!(capture::wanted(&automation).is_some());
                assert!(capture::locate(&automation, walk, 1.0).is_some());
                capture::frame_end(&automation, 1, Some(&placement), || {
                    Taken::Pixels(Readback {
                        width: 64,
                        height: 64,
                        format: READBACK_RGBA8,
                        data: &data,
                        blanked: Vec::new(),
                        covers: Vec::new(),
                        overflowed: false,
                    })
                })
            }));
            answer.try_recv().unwrap().unwrap();
        }
        eprintln!("image of a window showing {panels} panels: frame {} allocations", frames[1]);
        counts.push(frames[1]);
    }
    // What grows is the walk's own panels, nested: a few allocations each
    // (the located subtree's copy, and nesting's map and IDs).
    assert!(counts[2] - counts[0] <= 4 * 31, "{counts:?}");
}
