//! The tool strip, which native reads every frame (AGENTS.md, "Allocation"):
//! with nothing changed it allocates nothing, and a frame in which one thing
//! it says changes allocates the same however many came before.
//! Counted by this test binary's global allocator, on the measuring thread.
use std::ptr;

use rigging_alloc::allocations;
use wheelhouse_ffi::stream::*;
use wheelhouse_ffi::strip::*;
use wheelhouse_ffi::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const CONFIG: &str = include_str!("../../../data/sidebar/daily-driver.kdl");
const AGENTS: usize = 12;

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

fn read(text: Text) -> String {
    unsafe { String::from_utf8(std::slice::from_raw_parts(text.data, text.len).to_vec()).unwrap() }
}

unsafe fn apply(h: *mut WheelhouseCore, now: u64, kind: &str, id: &str, facts: &[(&str, String)]) {
    let set: Vec<String> = facts.iter().map(|(key, value)| format!(r#""{key}":{{"value":{value}}}"#)).collect();
    let patch = format!(
        r#"{{"type":"metadata-patch","target":{{"kind":"entity","value":{{"kind":"{kind}","id":"{id}"}}}},"source_id":"test","set":{{{}}},"unset":[]}}"#,
        set.join(",")
    );
    let mut error = ptr::null_mut();
    assert_eq!(wheelhouse_apply_patch_json(h, now, text("test"), text(&patch), &mut error), 1);
}

fn said(value: &str) -> String {
    format!(r#"{{"type":"text","value":"{value}"}}"#)
}

/// A convoy's workspace, open, with AGENTS agents.
unsafe fn crew() -> (*mut WheelhouseCore, WorkspaceIdView) {
    let mut error = ptr::null_mut();
    let h = wheelhouse_create(CONFIG.as_ptr(), CONFIG.len(), &mut error);
    assert!(error.is_null() && !h.is_null());
    apply(h, 1, "convoy", "c", &[("display.label", said("Strip"))]);
    let parent = r#"{"type":"entity-refs","value":[{"provider":"test","kind":"convoy","id":"c"}]}"#.to_owned();
    for agent in 0..AGENTS {
        let id = format!("s{agent}");
        let facts = [("display.label", said(&id)), ("subject.state", said("Live")), ("subject.parent", parent.clone())];
        apply(h, 1, "session", &id, &facts);
    }
    let workspace = WorkspaceIdView { bytes: [7; 16] };
    let mut activate: IntentView = std::mem::zeroed();
    activate.kind = WHEELHOUSE_INTENT_ACTIVATE;
    activate.entity = EntityView { provider: text("test"), kind: text("convoy"), id: text("c") };
    assert_eq!(wheelhouse_apply_intent(h, &activate, ptr::null_mut(), &mut error), WHEELHOUSE_INTENT_ACCEPTED);
    let effects = wheelhouse_effects_take(h, &mut error);
    let mut effect = std::mem::MaybeUninit::uninit();
    assert_eq!(wheelhouse_effects_get(effects, 0, effect.as_mut_ptr()), 1);
    let request = effect.assume_init().request_id;
    wheelhouse_effects_release(effects);
    assert_eq!(wheelhouse_complete(h, request, WHEELHOUSE_COMPLETE_MATERIALIZE, workspace, text(""), &mut error), 1);
    let open = WorkspaceInput { id: workspace, position: 0, name: text("w"), selected: 1 };
    assert_eq!(wheelhouse_observe(h, &open, 1, ptr::null(), 0, &mut error), 1);
    assert!(error.is_null());
    (h, workspace)
}

/// One frame's read, as C walks it: what every entry says.
unsafe fn frame(h: *mut WheelhouseCore, workspace: WorkspaceIdView, title: &str) -> (u64, usize) {
    let view =
        WheelhouseStripView { slot: text("u:1"), kind: text("terminal"), title: text(title), showing: 1, focused: 1, thread: ptr::null() };
    let mut error = ptr::null_mut();
    let strip = &*wheelhouse_strip_get(h, workspace, &view, 1, &mut error);
    assert!(error.is_null());
    let sections = std::slice::from_raw_parts(strip.sections, strip.section_count);
    (strip.generation, sections.iter().map(|section| section.entry_count).sum())
}

#[test]
fn an_idle_frame_allocates_nothing() {
    unsafe {
        let (h, workspace) = crew();
        let first = frame(h, workspace, "zsh");
        assert!(first.1 >= AGENTS, "{first:?}");
        let idle = allocations(|| {
            for _ in 0..1000 {
                assert_eq!(std::hint::black_box(frame(h, workspace, "zsh")), first);
            }
        });
        eprintln!("1000 idle frames reading a strip of {} entries: {idle} allocations", first.1);
        assert_eq!(idle, 0);
        wheelhouse_destroy(h);
    }
}

#[test]
fn a_busy_frame_allocates_the_same_however_many_came_before() {
    unsafe {
        let (h, workspace) = crew();
        let mut read_frame = vec![];
        for n in 0..200u64 {
            let state = said(if n % 2 == 0 { "Working" } else { "NeedsInput" });
            apply(h, 2 + n, "session", "s1", &[("status.state", state)]);
            let mut entries = 0;
            read_frame.push(allocations(|| entries = frame(h, workspace, "zsh").1));
            assert!(entries >= AGENTS);
        }
        let (min, max) = (read_frame.iter().min().unwrap(), read_frame.iter().max().unwrap());
        eprintln!("a frame after one agent's state changes: {min} to {max} allocations over {} frames", read_frame.len());
        let settled = &read_frame[20..];
        assert_eq!(settled[..settled.len() / 2].iter().max(), settled[settled.len() / 2..].iter().max(), "{read_frame:?}");
        wheelhouse_destroy(h);
    }
}

#[test]
fn a_strip_says_what_changed() {
    unsafe {
        let (h, workspace) = crew();
        let before = frame(h, workspace, "zsh");
        apply(h, 2, "session", "s1", &[("card.badges", r#"{"type":"string-list","value":["NeedsInput"]}"#.to_owned())]);
        let after = frame(h, workspace, "zsh");
        assert!(after.0 > before.0 && after.1 == before.1);
        let strip = &*wheelhouse_strip_get(h, workspace, ptr::null(), 0, ptr::null_mut());
        let agents = &*strip.sections;
        let entry = (0..agents.entry_count).map(|at| &*agents.entries.add(at)).find(|entry| read(entry.name) == "s1").unwrap();
        assert_eq!((read(entry.says), entry.flags & WHEELHOUSE_STRIP_ATTENTION), ("Waiting".into(), WHEELHOUSE_STRIP_ATTENTION));
        wheelhouse_destroy(h);
    }
}
