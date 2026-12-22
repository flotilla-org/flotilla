//! The local sections, groups and pins, and the record names, which native
//! reads every frame (AGENTS.md, "Allocation"): with nothing changed
//! neither allocates, and a frame that edits them allocates the same
//! however many came before.
//! Counted by this test binary's global allocator, on the measuring thread.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ptr,
};

use wheelhouse_ffi::locals::*;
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

fn read(text: Text) -> String {
    unsafe { String::from_utf8(std::slice::from_raw_parts(text.data, text.len).to_vec()).unwrap() }
}

unsafe fn sidebar() -> *mut WheelhouseCore {
    let mut error = ptr::null_mut();
    let h = wheelhouse_create(CONFIG.as_ptr(), CONFIG.len(), &mut error);
    assert!(error.is_null() && !h.is_null());
    assert_eq!(wheelhouse_set_keeps_default_group(h, 1, &mut error), 1);
    h
}

unsafe fn intent(kind: u32) -> LocalIntentView {
    let mut intent: LocalIntentView = std::mem::zeroed();
    intent.kind = kind;
    for field in [
        &mut intent.section,
        &mut intent.group,
        &mut intent.label,
        &mut intent.after,
        &mut intent.ghost,
        &mut intent.pin_label,
        &mut intent.source,
    ] {
        *field = text("");
    }
    intent.target = EntityView { provider: text(""), kind: text(""), id: text("") };
    intent
}

unsafe fn apply(h: *mut WheelhouseCore, intent: &LocalIntentView) {
    let mut error = ptr::null_mut();
    assert_eq!(wheelhouse_apply_local_intent(h, intent, ptr::null_mut(), &mut error), WHEELHOUSE_INTENT_ACCEPTED);
}

/// One frame's read, as C walks it: every section, group and pin.
unsafe fn frame(h: *mut WheelhouseCore) -> (u64, usize) {
    let mut error = ptr::null_mut();
    let locals = &*wheelhouse_locals_get(h, &mut error);
    assert!(error.is_null());
    let mut count = 0;
    for s in 0..locals.section_count {
        let section = &*locals.sections.add(s);
        for g in 0..section.group_count {
            count += (*section.groups.add(g)).pin_count + 1;
        }
    }
    std::hint::black_box(wheelhouse_record_names_generation(h, &mut error));
    (locals.generation, count)
}

/// A section of one group with a pin, read through the C ABI as edited.
#[test]
fn edits_read_back_through_the_view() {
    unsafe {
        let h = sidebar();
        let mut add = intent(WHEELHOUSE_LOCAL_ADD_SECTION);
        (add.section, add.group, add.label) = (text("s"), text("g"), text("Builds"));
        apply(h, &add);
        let mut pin = intent(WHEELHOUSE_LOCAL_ADD_PIN);
        (pin.group, pin.ghost, pin.pin_label) = (text("g"), text("ghost"), text("Gone"));
        pin.target = EntityView { provider: text("p"), kind: text("vessel"), id: text("v") };
        apply(h, &pin);
        let mut error = ptr::null_mut();
        let locals = &*wheelhouse_locals_get(h, &mut error);
        assert_eq!(locals.section_count, 2, "the default section, made first, and the new one");
        let section = &*locals.sections.add(1);
        assert_eq!((read(section.label), section.named), ("Builds".into(), 0));
        let group = &*section.groups;
        assert_eq!((read(group.id), group.is_default, group.pin_count), ("g".into(), 0, 1));
        let pin = &*group.pins;
        assert_eq!((read(pin.ghost), read(pin.label), read(pin.target.id)), ("ghost".into(), "Gone".into(), "v".into()));
        let mut delete = intent(WHEELHOUSE_LOCAL_DELETE_GROUP);
        delete.group = text("workspaces");
        assert_eq!(wheelhouse_apply_local_intent(h, &delete, ptr::null_mut(), &mut error), WHEELHOUSE_INTENT_REFUSED);
        assert!(!error.is_null());
        wheelhouse_string_free(error);
        wheelhouse_destroy(h);
    }
}

#[test]
fn an_idle_frame_allocates_nothing() {
    unsafe {
        let h = sidebar();
        let mut add = intent(WHEELHOUSE_LOCAL_ADD_SECTION);
        (add.section, add.group, add.label) = (text("s"), text("g"), text("Builds"));
        apply(h, &add);
        let first = frame(h);
        let idle = allocations(|| {
            for _ in 0..1000 {
                assert_eq!(std::hint::black_box(frame(h)), first);
            }
        });
        eprintln!("1000 idle frames reading the locals and record names: {idle} allocations");
        assert_eq!(idle, 0);
        wheelhouse_destroy(h);
    }
}

#[test]
fn an_editing_frame_allocates_the_same_however_many_came_before() {
    unsafe {
        let h = sidebar();
        let mut add = intent(WHEELHOUSE_LOCAL_ADD_SECTION);
        (add.section, add.group, add.label) = (text("s"), text("g"), text("Builds"));
        apply(h, &add);
        for ghost in ["a", "b", "c"] {
            let mut pin = intent(WHEELHOUSE_LOCAL_ADD_PIN);
            (pin.group, pin.ghost) = (text("g"), text(ghost));
            apply(h, &pin);
        }
        let mut per_frame = vec![];
        for _ in 0..200 {
            per_frame.push(allocations(|| {
                // The first pin moves to the end: a drag's one edit.
                let mut moving = intent(WHEELHOUSE_LOCAL_MOVE_PIN);
                let first = frame(h);
                let locals = &*wheelhouse_locals_get(h, ptr::null_mut());
                let group = &*(*locals.sections.add(1)).groups;
                let ghost = (*group.pins).ghost;
                (moving.group, moving.ghost) = (text("g"), ghost);
                apply(h, &moving);
                assert_ne!(frame(h).0, first.0);
            }));
        }
        let (min, max) = (per_frame.iter().min().unwrap(), per_frame.iter().max().unwrap());
        eprintln!("an editing frame: {min} to {max} allocations over {} frames", per_frame.len());
        let settled = &per_frame[10..];
        assert_eq!(settled[..settled.len() / 2].iter().max(), settled[settled.len() / 2..].iter().max(), "{per_frame:?}");
        wheelhouse_destroy(h);
    }
}
