//! The picker's per-frame calls through the C ABI (AGENTS.md, "Allocation"):
//! what it shows, and how what its workspace started is going, allocate
//! nothing while nothing changes; a choice does.
//! Counted by this test binary's global allocator, on the measuring thread.
use std::{mem::MaybeUninit, ptr};

use rigging_alloc::allocations;
use wheelhouse_ffi::picker::*;
use wheelhouse_ffi::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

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

/// The project a picker starts in, as its subscription gives it.
const PROJECT: &str = r#"{"target": {"kind": "entity", "value": {"kind": "project", "id": "project:fleet"}}, "source_id": "s", "unset": [], "set": {
  "entity.kind": {"value": {"type": "text", "value": "project"}}, "display.label": {"value": {"type": "text", "value": "Fleet"}}}}"#;

/// As flotilla prints what it says of a start it takes: nothing.
const FLOTILLA: &str = "#!/bin/sh\nexit 0\n";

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
        let row = WorkspaceInput { id: workspace, position: 0, name: text("New…"), selected: 1 };
        assert_eq!(wheelhouse_observe(h, &row, 1, ptr::null(), 0, &mut error), 1);
        wheelhouse_picker_answer_previews(h, Some(previews));
        let frame = || {
            let mut picker = MaybeUninit::<PickerView>::zeroed();
            assert_eq!(wheelhouse_picker_show(h, workspace, 0, None, picker.as_mut_ptr(), ptr::null_mut()), 1);
            assert_eq!(picker.assume_init_ref().kind_count, 1);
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

        let bin = std::env::temp_dir().join(format!("wheelhouse-picker-allocations-{}", std::process::id()));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("flotilla"), FLOTILLA).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(bin.join("flotilla"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()));
        assert_eq!(wheelhouse_apply_patch_json(h, 1, text("fleet"), text(PROJECT), &mut error), 1);
        wheelhouse_picker_act(h, workspace, WHEELHOUSE_PICKER_UNDO, text("harness=code"), text(""), ptr::null_mut());
        frame();
        let started = wheelhouse_picker_start(h, workspace, text("Go"), 0, None, ptr::null_mut(), &mut error);
        assert!(error.is_null(), "{:?}", std::ffi::CStr::from_ptr(error));
        assert_eq!(started, WHEELHOUSE_INTENT_ACCEPTED);
        let starting = || {
            let mut start = MaybeUninit::<StartView>::zeroed();
            assert_eq!(wheelhouse_start_held(h, workspace), 1);
            assert_eq!(wheelhouse_start_shown(h, workspace, start.as_mut_ptr()), 1);
        };
        let first = allocations(starting);
        // Flotilla's answer changes what it says, and nothing does after.
        while allocations(starting) == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let idle: Vec<u64> = (0..200).map(|_| allocations(starting)).collect();
        eprintln!("a start's frame through the C ABI: {first} allocations at first, {:?} at most idle", idle.iter().max());
        assert!(idle.iter().all(|&n| n == 0), "an idle start's frame allocated: {idle:?}");

        wheelhouse_provider_set_stale(h, text("fleet"), 1, ptr::null_mut());
        wheelhouse_provider_set_unrouted(h, text("fleet"), text("feta"));
        let lost = allocations(starting);
        let away = || {
            starting();
            assert_eq!(wheelhouse_picker_started_out_of_reach(h, workspace, ptr::null_mut()), 0);
        };
        away();
        let idle: Vec<u64> = (0..200).map(|_| allocations(away)).collect();
        eprintln!("the same out of reach: {lost} allocations at first, {:?} at most idle", idle.iter().max());
        assert!(idle.iter().all(|&n| n == 0), "a start out of reach allocated: {idle:?}");
        std::fs::remove_dir_all(&bin).unwrap();
        wheelhouse_destroy(h);
    }
}
