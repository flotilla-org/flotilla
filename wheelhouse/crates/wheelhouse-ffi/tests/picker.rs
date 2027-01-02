//! The picker over the C ABI against a `flotilla` on the PATH: it runs `convoy preview` for what is
//! chosen and wakes the host with the answer, and `convoy start` only once flotilla would take it.
#![cfg(unix)]
use std::{
    mem::MaybeUninit,
    os::unix::fs::PermissionsExt,
    ptr,
    sync::{mpsc, Mutex, OnceLock},
};

use wheelhouse_ffi::picker::*;
use wheelhouse_ffi::*;

const CONFIG: &str = include_str!("../../../data/sidebar/daily-driver.kdl");

/// Offers one workflow, takes a preview of codex and refuses one of anything else, and prints
/// nothing of a start but its refusal.
const FLOTILLA: &str = r#"#!/bin/sh
case "$*" in
  *"convoy start"*) echo 'error: the fleet is full' >&2; exit 1;;
  *claude-code*) ready=false; refusals='{"field":"harness","role":"worker","reason":"it is not installed"}';;
  *) ready=true; refusals='';;
esac
cat <<PREVIEW
{"ready": $ready, "refusals": [$refusals], "fields": [
  {"name": "project", "label": "Project", "value": "fleet", "source": {"kind": "fleet"}},
  {"name": "workflow", "label": "Task", "value": "task", "source": {"kind": "builtin"},
   "options": [{"value": "task", "label": "Do a job", "prompt": "What?", "offered": true}]},
  {"name": "harness", "role": "worker", "capability": "code", "label": "Harness", "value": "codex", "source": {"kind": "builtin"},
   "options": [{"value": "codex"}, {"value": "claude-code"}]}]}
PREVIEW
"#;

/// The project a picker starts in, as its subscription gives it.
const PROJECT: &str = r#"{"target": {"kind": "entity", "value": {"kind": "project", "id": "project:fleet"}}, "source_id": "s", "unset": [], "set": {
  "entity.kind": {"value": {"type": "text", "value": "project"}}, "display.label": {"value": {"type": "text", "value": "Fleet"}}}}"#;

static WOKEN: OnceLock<Mutex<mpsc::Sender<()>>> = OnceLock::new();

extern "C" fn wake() {
    WOKEN.get().unwrap().lock().unwrap().send(()).unwrap();
}

fn text(text: &str) -> Text {
    Text { data: text.as_ptr(), len: text.len() }
}

unsafe fn read(text: &Text) -> String {
    String::from_utf8(std::slice::from_raw_parts(text.data, text.len).to_vec()).unwrap()
}

#[test]
fn a_picker_asks_flotilla_and_starts_only_what_it_would_take() {
    let bin = std::env::temp_dir().join(format!("wheelhouse-picker-{}", std::process::id()));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("flotilla"), FLOTILLA).unwrap();
    std::fs::set_permissions(bin.join("flotilla"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()));
    let (sent, woken) = mpsc::channel();
    assert!(WOKEN.set(Mutex::new(sent)).is_ok());

    unsafe {
        let mut error = ptr::null_mut();
        let h = wheelhouse_create(CONFIG.as_ptr(), CONFIG.len(), &mut error);
        assert_eq!(wheelhouse_apply_patch_json(h, 1, text("fleet"), text(PROJECT), &mut error), 1);
        let workspace = WorkspaceIdView { bytes: [7; 16] };
        let mut intent: IntentView = std::mem::zeroed();
        intent.kind = WHEELHOUSE_INTENT_NEW_WORKSPACE;
        intent.workspace_id = workspace;
        assert_eq!(wheelhouse_apply_intent(h, &intent, ptr::null_mut(), &mut error), WHEELHOUSE_INTENT_ACCEPTED);
        let row = WorkspaceInput { id: workspace, position: 0, name: text("New…"), selected: 1 };
        assert_eq!(wheelhouse_observe(h, &row, 1, ptr::null(), 0, &mut error), 1);
        let show = || {
            let mut picker = MaybeUninit::<PickerView>::zeroed();
            assert_eq!(wheelhouse_picker_show(h, workspace, 0, Some(wake), picker.as_mut_ptr(), ptr::null_mut()), 1);
            picker.assume_init()
        };
        // Each answer wakes the host, which shows the picker again.
        let settled = || {
            while show().asking != 0 {
                woken.recv().unwrap();
            }
            show()
        };
        let act = |act, key, value| wheelhouse_picker_act(h, workspace, act, text(key), text(value), ptr::null_mut());
        let start = |error| wheelhouse_picker_start(h, workspace, text("Go"), 0, Some(wake), ptr::null_mut(), error);

        assert_eq!(show().kind_count, 0, "nothing is offered before flotilla says");
        let shown = settled();
        assert_eq!(shown.kind_count, 1);
        assert_eq!(read(&(*shown.kinds).label), "Do a job");

        assert_eq!(act(WHEELHOUSE_PICKER_CHOOSE_WORKFLOW, "task", ""), 1);
        settled();
        assert_eq!(act(WHEELHOUSE_PICKER_CHOOSE, "harness=code", "claude-code"), 1);
        let shown = settled();
        assert_eq!((shown.ready, shown.trouble_count), (0, 1));
        assert_eq!(read(&(*shown.troubles).text), "it is not installed");
        assert_eq!(start(&mut error), WHEELHOUSE_INTENT_REFUSED);
        wheelhouse_string_free(error);
        error = ptr::null_mut();

        assert_eq!(act(WHEELHOUSE_PICKER_UNDO, "harness=code", ""), 1);
        assert_eq!(settled().ready, 1);
        assert_eq!(start(&mut error), WHEELHOUSE_INTENT_ACCEPTED);
        assert_eq!((wheelhouse_start_held(h, workspace), wheelhouse_workspace_has_subject(h, workspace)), (1, 1));
        let mut shown = MaybeUninit::<StartView>::zeroed();
        assert_eq!(wheelhouse_start_shown(h, workspace, shown.as_mut_ptr()), 1);
        assert_eq!((read(&shown.assume_init_ref().message), shown.assume_init_ref().over), ("Go".to_owned(), 0));
        let mut refused = MaybeUninit::<Text>::zeroed();
        while wheelhouse_picker_start_refusal(h, workspace, refused.as_mut_ptr()) == 0 {
            woken.recv().unwrap();
        }
        assert_eq!(read(refused.assume_init_ref()), "the fleet is full");
        // It is a picker again, as it was.
        assert_eq!((wheelhouse_start_held(h, workspace), wheelhouse_workspace_has_subject(h, workspace)), (0, 0));
        assert_eq!(settled().ready, 1);
        wheelhouse_destroy(h);
    }
    std::fs::remove_dir_all(&bin).unwrap();
}
