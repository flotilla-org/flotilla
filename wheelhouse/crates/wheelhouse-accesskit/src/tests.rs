//! The C boundary: records read as the ingress lays them out, IDs written
//! as the endpoint names them, actions drained by route, and what a frame
//! allocates (AGENTS.md, "Allocation"), counted by this test binary's
//! global allocator on the measuring thread only.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::mem::{align_of, offset_of, size_of};

use accesskit::{Action, NodeId};
use hegel::generators as gs;
use hegel::TestCase;
use wheelhouse_core::automation::{PanelAddress, ViewAddress, ViewOwner};
use wheelhouse_core::WorkspaceId;
use wheelhouse_ingress::{AutomationIdParts, PlacementNode, PlacementProps};

use super::*;
use crate::fixture::Walk;
use crate::records::{
    node_id, Props, CARD, OVERLAY, OWNER_WINDOW, OWNER_WORKSPACE, PANEL, ROW, SECTION, TAB, TAB_STRIP, TILE, VIEW, WINDOW, WORKSPACE,
};

// The records are the ingress's, read in place: same size, alignment and
// field offsets.
#[test]
fn records_are_laid_out_as_the_ingress_lays_them_out() {
    assert_eq!((size_of::<Record>(), align_of::<Record>()), (size_of::<PlacementNode>(), align_of::<PlacementNode>()));
    assert_eq!((size_of::<Props>(), align_of::<Props>()), (size_of::<PlacementProps>(), align_of::<PlacementProps>()));
    assert_eq!(size_of::<IdParts>(), size_of::<AutomationIdParts>());
    assert_eq!(
        [
            offset_of!(Record, id),
            offset_of!(Record, name),
            offset_of!(Record, parent),
            offset_of!(Record, state),
            offset_of!(Record, props)
        ],
        [
            offset_of!(PlacementNode, id),
            offset_of!(PlacementNode, name),
            offset_of!(PlacementNode, parent),
            offset_of!(PlacementNode, state),
            offset_of!(PlacementNode, props)
        ]
    );
    assert_eq!(
        [offset_of!(Props, scale), offset_of!(Props, has_expanded), offset_of!(Props, item_names), offset_of!(Props, item_highlighted)],
        [
            offset_of!(PlacementProps, scale),
            offset_of!(PlacementProps, has_expanded),
            offset_of!(PlacementProps, item_names),
            offset_of!(PlacementProps, item_highlighted)
        ]
    );
    assert_eq!(
        [offset_of!(IdParts, number), offset_of!(IdParts, row)],
        [offset_of!(AutomationIdParts, number), offset_of!(AutomationIdParts, row)]
    );
}

// The IDs written without allocating are the endpoint's (automation-endpoint.md,
// "Automation IDs"), built here from the Core's addresses: every kind, both
// owners and none, keys and none, the previous instance or not. Parts that
// name nothing write nothing the tree keeps.
#[hegel::test(test_cases = 300)]
fn ids_are_the_endpoints(tc: TestCase) {
    let id = WorkspaceId::from_bytes(tc.draw(gs::arrays(gs::integers::<u8>())));
    let other = WorkspaceId::from_bytes(tc.draw(gs::arrays(gs::integers::<u8>())));
    let owner_code = tc.draw(gs::integers::<u32>().max_value(OWNER_WINDOW));
    let key = ["", "primary", "u:12", "1:p7:x"][tc.draw(gs::integers::<usize>().max_value(3))];
    let row = ["", "5:other1:x"][tc.draw(gs::integers::<usize>().max_value(1))];
    let number = tc.draw(gs::integers::<u64>());
    let previous = tc.draw(gs::booleans());
    let kind = tc.draw(gs::integers::<u32>().min_value(WINDOW).max_value(TAB));
    let parts = Parts { owner: owner_code, id: id.to_bytes(), key, previous, number, row, other: other.to_bytes() };
    let owner = match owner_code {
        OWNER_WORKSPACE => Some(ViewOwner::Workspace(id)),
        OWNER_WINDOW => Some(ViewOwner::Window(id)),
        _ => None,
    };
    let panel =
        owner.map(|owner| PanelAddress { owner, id: if key.is_empty() { number.to_string() } else { key.to_owned() } }.automation_id());
    let view = owner.filter(|_| !key.is_empty()).map(|owner| ViewAddress { owner, key: key.to_owned(), previous }.automation_id());
    let keyed = |s: String| (!key.is_empty()).then_some(s);
    let expected = match kind {
        WINDOW => Some(format!("window/{id}")),
        WORKSPACE => Some(format!("workspace/{id}")),
        PANEL => panel,
        TAB_STRIP => panel.map(|p| format!("{p}/tabs")),
        VIEW => view,
        TAB => view.map(|v| format!("{v}/tab")),
        SECTION => keyed(format!("window/{id}/section/{key}")),
        ROW => keyed(format!("window/{id}/section/{key}/row/{row}")).filter(|_| !row.is_empty()),
        CARD => keyed(format!("window/{id}/card/{key}")),
        OVERLAY => keyed(format!("window/{id}/overlay/{key}")),
        TILE => Some(format!("window/{id}/overview/tile/{other}")),
        _ => unreachable!(),
    };
    let mut written = String::new();
    let named = parts.names(kind) && parts.write_id(kind, &mut written).is_ok();
    assert_eq!(named.then_some(written), expected);
}

extern "C" fn no_wake() {}

// glue: each route reaches C with its parts and texts, the queue drains in
// order, and an action on a node that has gone is dropped.
#[test]
fn drained_actions_reach_c_in_order_and_gone_nodes_are_dropped() {
    let window = crate::fixture::Window { palette: None, ..crate::fixture::example() };
    let walk = Walk::of(&window);
    let mut ak = WheelhouseAccessKit(Shim::new(Some(no_wake)));
    ak.0.open_headless(7, &window.id_string());
    unsafe { ak.0.update(7, &walk.records) };
    let ws = format!("workspace/{}", WorkspaceId::from_bytes([9; 16]));
    let id = |s: String| NodeId(node_id(s.as_bytes()));
    ak.0.ask(7, id(format!("{ws}/view/u:1/tab")), Action::Click);
    ak.0.ask(7, id(format!("{ws}/view/u:9/tab")), Action::Click);
    ak.0.ask(7, id(format!("{ws}/panel/1")), Action::Focus);
    assert_eq!(unsafe { wheelhouse_accesskit_pending(&ak) }, 1);
    unsafe extern "C" fn record(context: *mut c_void, action: *const RoutedAction) {
        let seen = &mut *(context as *mut Vec<(u32, u32, String, u64)>);
        let a = &*action;
        seen.push((a.route, a.focus, a.node.view.key.str().unwrap().to_owned(), a.panel.number));
    }
    let mut seen: Vec<(u32, u32, String, u64)> = Vec::new();
    unsafe { wheelhouse_accesskit_drain(&mut ak, Some(record), &mut seen as *mut _ as *mut c_void) };
    assert_eq!(seen, [(SELECT_TAB, 0, "u:1".to_owned(), 1), (FOCUS_PANEL, 1, String::new(), 0)]);
    assert_eq!(unsafe { wheelhouse_accesskit_pending(&ak) }, 0);
}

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

// An idle frame allocates nothing in Rust, with a tool connected or not:
// the walk is taken into buffers kept from the last frame, compared, and
// nothing is sent. Draining an empty queue allocates nothing either. A
// changed frame builds nodes only for what changed, so a renamed tab
// costs a few allocations however big the window, and an unwanted tree
// (no tool) is never taken at all.
#[test]
fn an_idle_frame_allocates_nothing() {
    let mut window = crate::fixture::example();
    let big = (0..40).map(|r| crate::fixture::Row {
        key: format!("1:r{r}"),
        name: format!("row {r}"),
        depth: 0,
        expanded: None,
        selected: false,
    });
    window.rows.extend(big);
    let walk = Walk::of(&window);
    let mut ak = WheelhouseAccessKit(Shim::new(Some(no_wake)));
    ak.0.open_headless(1, &window.id_string());
    // As C opens, places and keeps every window every frame.
    let spec = WindowSpec { key: 2, id: [1; 16], handle: std::ptr::null_mut() };
    let place = WindowPlace { outer: [0., 0., 800., 600.], inner: [0., 0., 800., 600.], focused: 1 };
    let keys = [1, 2];
    let frame = |ak: &mut WheelhouseAccessKit| unsafe {
        wheelhouse_accesskit_open(ak, &spec);
        wheelhouse_accesskit_place(ak, 1, &place);
        wheelhouse_accesskit_place(ak, 2, &place);
        ak.0.update(1, &walk.records);
        ak.0.update(2, &walk.records);
        wheelhouse_accesskit_keep(ak, keys.as_ptr(), keys.len());
        wheelhouse_accesskit_drain(ak, None, std::ptr::null_mut());
    };
    // Warm: the first frame fills the buffers, and (on macOS) makes the
    // pthread mutexes behind its locks, which std allocates on first use.
    frame(&mut ak);
    frame(&mut ak);
    let idle = allocations(|| frame(&mut ak));
    eprintln!("idle frame: {idle} allocations");
    assert_eq!(idle, 0);
    window.panels[0].tabs[0].label = "renamed".into();
    let renamed = Walk::of(&window);
    let busy = allocations(|| unsafe { ak.0.update(1, &renamed.records) });
    eprintln!("busy frame (one tab renamed, {} records): {busy} allocations", renamed.records.len());
    assert!(busy > 0 && busy < 16, "{busy}");
    let back = allocations(|| unsafe { ak.0.update(1, &walk.records) });
    assert_eq!(back, busy, "a changed frame's allocations don't grow from frame to frame");
}

// A tool that comes before any walk waits for one frame, not for ever: the
// next frame's update serves it even when its walk has no window, so
// pending() doesn't keep requesting frames.
#[test]
fn a_waiting_tool_asks_for_one_frame() {
    let window = crate::fixture::example();
    let mut ak = WheelhouseAccessKit(Shim::new(Some(no_wake)));
    ak.0.open_headless(1, &window.id_string());
    assert!(ak.0.activate(1).is_none(), "no tree before a walk");
    assert!(ak.0.pending());
    unsafe { ak.0.update(1, &[]) };
    assert!(!ak.0.pending(), "a frame without the window's walk still serves the wait");
    // The tool then gets the whole tree with the first walk.
    let walk = Walk::of(&window);
    unsafe { ak.0.update(1, &walk.records) };
    assert!(!ak.0.pending());
}
