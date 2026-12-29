//! The picker's per-frame calls through the C ABI (AGENTS.md, "Allocation"):
//! what it shows, and whether its workspace started a convoy, allocate
//! nothing while nothing changes; a choice does. The tables crate's
//! picker_allocations counts a waiting picker's frames, which need a start.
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

const PREVIEW: &str = r#"{
  "ready": true,
  "fields": [
    { "name": "project", "label": "Project", "value": "fleet", "source": { "kind": "fleet" } },
    { "name": "workflow", "label": "Task", "value": "task", "source": { "kind": "builtin" },
      "options": [{ "value": "task", "label": "Do a job", "help": "One agent", "prompt": "What?", "offered": true }] },
    { "name": "harness", "role": "worker", "capability": "code", "label": "Harness", "value": "codex", "source": { "kind": "builtin" },
      "options": [{ "value": "codex" }, { "value": "claude-code" }] }
  ]
}"#;

extern "C" fn previews(_argv: *const Text, _count: usize, answer: *mut Text) -> u32 {
    unsafe { *answer = text(PREVIEW) };
    1
}

fn text(text: &str) -> Text {
    Text { data: text.as_ptr(), len: text.len() }
}

#[test]
fn a_pickers_frame_allocates_only_when_something_changed() {
    unsafe {
        let mut error = ptr::null_mut();
        let h = wheelhouse_create(CONFIG.as_ptr(), CONFIG.len(), &mut error);
        assert!(error.is_null() && !h.is_null());
        let workspace = WorkspaceIdView { bytes: [7; 16] };
        assert_eq!(wheelhouse_workspace_register(h, workspace, &mut error), 1);
        wheelhouse_picker_answer_previews(h, Some(previews));
        let frame = || {
            let mut picker = MaybeUninit::<PickerView>::zeroed();
            assert_eq!(wheelhouse_picker_show(h, workspace, None, picker.as_mut_ptr(), ptr::null_mut()), 1);
            assert_eq!(picker.assume_init_ref().tile_count, 1);
            let mut convoy = MaybeUninit::<Text>::zeroed();
            assert_eq!(wheelhouse_picker_started_convoy(h, workspace, convoy.as_mut_ptr()), 0);
            assert_eq!(wheelhouse_picker_started_published(h, workspace), 0);
            assert_eq!(wheelhouse_picker_start_refusal(h, workspace, convoy.as_mut_ptr()), 0);
        };
        frame();
        wheelhouse_picker_act(h, workspace, WHEELHOUSE_PICKER_CHOOSE_WORKFLOW, text("task"), text(""), ptr::null_mut());
        wheelhouse_picker_act(h, workspace, WHEELHOUSE_PICKER_TOGGLE_OPTIONS, text(""), text(""), ptr::null_mut());
        frame();
        let idle: Vec<u64> = (0..200).map(|_| allocations(frame)).collect();
        wheelhouse_picker_act(h, workspace, WHEELHOUSE_PICKER_CHOOSE, text("harness=code"), text("claude-code"), ptr::null_mut());
        let busy = allocations(frame);
        eprintln!("a picker's frame through the C ABI: {:?} allocations at most idle, {busy} after a choice", idle.iter().max());
        assert!(idle.iter().all(|&n| n == 0), "an idle picker's frame allocated: {idle:?}");
        assert!(busy > 0, "a choice is asked about");
        wheelhouse_destroy(h);
    }
}
