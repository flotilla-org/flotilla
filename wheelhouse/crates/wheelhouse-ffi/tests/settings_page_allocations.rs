//! What Settings costs the Rust heap (AGENTS.md, "Allocation"): nothing while
//! what it shows stays as it is, though it is asked for every frame.
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr;

use rigging_alloc::allocations;
use wheelhouse_ffi::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

fn text(text: &str) -> Text {
    Text { data: text.as_ptr(), len: text.len() }
}

fn read(text: &Text) -> &str {
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(text.data, text.len) }).unwrap()
}

extern "C" fn held(_: *mut c_void, _: Text) -> Text {
    text("")
}

fn show(page: *mut WheelhouseSettingsPage, settings: *const WheelhouseSettings, stamp: u64) -> WheelhouseSettingsView {
    let mut view = MaybeUninit::uninit();
    unsafe {
        wheelhouse_settings_page_show(page, settings, held, ptr::null_mut(), stamp, text("Fleet"), view.as_mut_ptr());
        view.assume_init()
    }
}

#[test]
fn settings_allocates_only_when_what_it_shows_changes() {
    let (settings, page) = (wheelhouse_settings_new(), wheelhouse_settings_page_new());
    for name in ["theme", "text", "window", "sidebar", "terminal", "keys", "overview", "privacy", "project"] {
        assert_eq!(unsafe { wheelhouse_settings_page_open(page, text(name)) }, 1);
        let mut first = None;
        let opening = allocations(|| first = Some(show(page, settings, 1)));
        let first = first.unwrap();
        let idle = allocations(|| (0..1000).for_each(|_| assert_eq!(show(page, settings, 1).generation, first.generation)));
        eprintln!("{name}: {opening} allocations to open, {idle} over 1000 idle frames");
        assert_eq!(idle, 0);
        assert!(first.row_count > 0 && first.tab_count == 9);
    }
    unsafe {
        wheelhouse_settings_page_open(page, text("sidebar"));
        let before = show(page, settings, 1).generation;
        let mut keep = text("");
        wheelhouse_setting_change(settings, text("tab_gap"), WHEELHOUSE_CHANGE_TO, text("0.1"), text(""), &mut keep);
        let view = show(page, settings, 1);
        assert!(view.generation > before);
        let rows = std::slice::from_raw_parts(view.rows, view.row_count);
        let gap = rows.iter().find(|row| read(&row.key) == "tab_gap").unwrap();
        assert_eq!((read(&gap.shown), read(&gap.source), gap.undoes, read(&gap.back_to)), ("0.1", "You", 1, "0.4"));
        // What the host holds moved.
        assert!(show(page, settings, 2).generation > view.generation);
        assert_eq!(wheelhouse_settings_page_open(page, text("elsewhere")), 0);
        wheelhouse_settings_page_free(page);
        wheelhouse_settings_free(settings);
    }
}
