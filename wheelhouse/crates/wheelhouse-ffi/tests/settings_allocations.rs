//! What a frame's setting reads cost the Rust heap (AGENTS.md,
//! "Allocation"): nothing, whether values are saved, defaulted or changing.
//! Only the first sight of a value that can't be read allocates, to say so.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ptr,
};

use wheelhouse_ffi::*;

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    // At a thread's teardown the counters may be gone: nothing to count.
    let _ = COUNTING.try_with(|on| on.get().then(|| COUNT.try_with(|n| n.set(n.get() + 1))));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        System.realloc(ptr, layout, size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations(f: impl FnOnce()) -> u64 {
    COUNT.set(0);
    COUNTING.set(true);
    f();
    COUNTING.set(false);
    COUNT.get()
}

fn text(text: &str) -> Text {
    Text { data: text.as_ptr(), len: text.len() }
}

/// Reads five settings as a frame does, with `gap` saved by the user;
/// returns the gap, and whether there was anything to tell the user.
fn frame(h: *mut WheelhouseSettings, gap: &str) -> (f32, bool) {
    let mut last = (0.0, false);
    for (name, want) in [
        ("animations", WHEELHOUSE_SETTING_SWITCH),
        ("font_size", WHEELHOUSE_SETTING_COUNT),
        ("tab_style", WHEELHOUSE_SETTING_TEXT),
        ("welcome_background", WHEELHOUSE_SETTING_TEXT),
        ("panel_gap", WHEELHOUSE_SETTING_AMOUNT),
    ] {
        let mut saved = [text(""); WHEELHOUSE_SETTING_LEVELS];
        if name == "welcome_background" {
            saved[WHEELHOUSE_SETTING_USER as usize] = text(if gap == "1" { "still:eddy" } else { "copper" });
        }
        if name == "panel_gap" {
            saved[WHEELHOUSE_SETTING_USER as usize] = text(gap);
        }
        let query = WheelhouseSettingQuery {
            name: text(name),
            kind: text("text"),
            look: text(""),
            saved,
            levels: (1 << WHEELHOUSE_SETTING_LEVELS) - 1,
            own: 0,
            declared: ptr::null(),
        };
        let mut value = WheelhouseSettingValue { on: 0, count: 0, amount: 0.0, text: text(""), message: text("") };
        assert_eq!(unsafe { wheelhouse_setting_read(h, &query, want, &mut value) }, 1);
        last = (value.amount, value.message.len != 0);
    }
    last
}

#[test]
fn reading_settings_allocates_only_to_report_an_unreadable_value() {
    let h = wheelhouse_settings_new();
    frame(h, "0.5");
    let idle = allocations(|| (0..1000).for_each(|_| assert_eq!(frame(h, "0.5"), (0.5, false))));
    let busy = allocations(|| (0..1000).for_each(|n| assert_eq!(frame(h, ["0.25", "1"][n % 2]), ([0.25, 1.0][n % 2], false))));
    let first = allocations(|| assert_eq!(frame(h, "wide"), (0.75, true)));
    let after = allocations(|| (0..1000).for_each(|_| assert_eq!(frame(h, "wide"), (0.75, false))));
    eprintln!("setting reads: {idle} allocations over 1000 idle frames, {busy} over 1000 changing ones, {first} to report, {after} after");
    assert_eq!((idle, busy, after), (0, 0, 0));
    assert!(first > 0);
    unsafe { wheelhouse_settings_free(h) };
}
