//! What a workspace's variables cost a frame (AGENTS.md, "Allocation"): the
//! calls a table View and a View that shows its row make each frame, as a C
//! host makes them, counted by this test binary's global allocator.
use std::{ffi::c_char, mem::MaybeUninit, ptr};

use wheelhouse_core::WorkspaceId;
use wheelhouse_ffi::following::{
    wheelhouse_followed, wheelhouse_select, wheelhouse_selection_known, wheelhouse_selection_stands, wheelhouse_slot_add_following,
    FollowedView, SelectionView,
};
use wheelhouse_ffi::tables::{wheelhouse_table_bind, wheelhouse_table_free, wheelhouse_table_open};
use wheelhouse_ffi::{
    wheelhouse_create, wheelhouse_destroy, wheelhouse_observe, wheelhouse_slot_set, wheelhouse_workspace_register, Bytes, Text,
    ViewSpecView, WorkspaceInput, WHEELHOUSE_REBIND_REPLACE, WHEELHOUSE_SLOT_FILE,
};

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const CONFIG: &str = include_str!("../../wheelhouse-core/tests/fixtures/abbreviation.kdl");

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

fn allocations(f: impl FnOnce()) -> u64 {
    rigging_alloc::counted(f).1.allocations
}

#[test]
fn an_idle_frame_of_a_table_and_what_follows_it_allocates_nothing() {
    unsafe {
        let mut error: *mut c_char = ptr::null_mut();
        let core = wheelhouse_create(CONFIG.as_ptr(), CONFIG.len(), &mut error);
        let id = WorkspaceId::from_bytes([5; 16]);
        assert_eq!(wheelhouse_workspace_register(core, id.into(), &mut error), 1);
        let workspace = WorkspaceInput { id: id.into(), position: 0, name: text("desk"), selected: 1 };
        assert_eq!(wheelhouse_observe(core, &workspace, 1, ptr::null(), 0, &mut error), 1);
        let mut list: ViewSpecView = std::mem::zeroed();
        list.content = WHEELHOUSE_SLOT_FILE;
        list.path = text("/list");
        assert_eq!(wheelhouse_slot_set(core, id.into(), text("u:0"), &list, WHEELHOUSE_REBIND_REPLACE, &mut error), 1);
        let mut key = MaybeUninit::<Bytes>::uninit();
        assert_eq!(wheelhouse_slot_add_following(core, id.into(), text("u:0"), text("table"), 0, key.as_mut_ptr(), &mut error), 1);
        let table = wheelhouse_table_open(text("records"), 20.0, 8.0, 0, None);
        assert!(!table.is_null());

        let mut choose = |item: &str| {
            let selection = SelectionView { item: text(item), title: text(item), about: ptr::null(), about_count: 0, text: text(item) };
            assert_eq!(wheelhouse_select(core, id.into(), text("u:0"), text("row"), &selection, &mut error), 1);
        };
        let frame = || {
            wheelhouse_table_bind(table, core, id.into());
            wheelhouse_selection_stands(core, id.into(), text("u:0"), 0);
            assert_eq!(wheelhouse_selection_known(core, id.into(), text("u:0"), text("row")), 1);
            let mut followed = MaybeUninit::<FollowedView>::uninit();
            assert_eq!(wheelhouse_followed(core, id.into(), text("u:1"), followed.as_mut_ptr()), 1);
        };
        choose("m:1");
        frame();
        let idle = (0..200).map(|_| allocations(frame)).max();
        let busy = allocations(|| {
            choose("m:2");
            frame();
        });
        eprintln!("a table and its follower: an idle frame {idle:?} allocations, a changed choice {busy}");
        assert!(idle == Some(0) && busy > 0, "{idle:?}, {busy}");
        wheelhouse_table_free(table);
        wheelhouse_destroy(core);
    }
}
