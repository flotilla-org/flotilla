//! What a list costs the Rust heap (AGENTS.md, "Allocation"): nothing in a
//! frame that only shows it, nor to fill it again once its buffers have grown.
use std::{ffi::c_void, mem::MaybeUninit, ptr};

use rigging_alloc::allocations;
use wheelhouse_ffi::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

extern "C" fn saved(_: *mut c_void, name: Text, query: *mut WheelhouseSettingQuery) {
    let name = unsafe { std::slice::from_raw_parts(name.data, name.len) };
    let query = unsafe { &mut *query };
    query.levels = 1 << WHEELHOUSE_SETTING_DEVICE;
    if name == b"panel_gap" {
        query.saved[WHEELHOUSE_SETTING_DEVICE as usize] = text("0.1+0.1");
    }
}

unsafe fn fill(list: *mut WheelhouseList, settings: *const WheelhouseSettings, query: &str) {
    wheelhouse_list_begin(list, text(query));
    let command = WheelhouseListItem { owner: 0, id: text("open"), label: text("Open"), about: text("Opens a file.") };
    let binding = text("Ctrl + O");
    for _ in 0..150 {
        wheelhouse_list_command(list, &command, text(""), &binding, 1);
    }
    wheelhouse_list_settings(list, settings, text("user"), 1, saved, ptr::null_mut());
}

unsafe fn show(list: *mut WheelhouseList) {
    let mut row = MaybeUninit::uninit();
    for index in 0..wheelhouse_list_count(list) {
        assert_eq!(wheelhouse_list_row(list, index, row.as_mut_ptr()), 1);
        let mut places = [0; 8];
        wheelhouse_list_find(text("o p"), row.assume_init_ref().label, places.as_mut_ptr(), 4);
    }
    let mut selection = MaybeUninit::uninit();
    wheelhouse_list_selected(list, selection.as_mut_ptr());
}

#[test]
fn a_list_allocates_only_until_its_buffers_have_grown() {
    unsafe {
        let list = wheelhouse_list_new();
        let settings = wheelhouse_settings_new();
        wheelhouse_you_load(settings, &text("panel_gap 0.5\ntab_style \"line\"\n"));
        let first = allocations(|| fill(list, settings, ""));
        let idle = allocations(|| (0..1000).for_each(|_| show(list)));
        let keys = allocations(|| (0..1000).for_each(|_| wheelhouse_list_step(list, 1, 0)));
        // Every query is no longer than the one before.
        fill(list, settings, "o p e n");
        let typing = allocations(|| ["o p e", "o p", "o", ""].map(|query| fill(list, settings, query)).into_iter().collect());
        println!("filling it first: {first}; 1,000 idle frames: {idle}; 1,000 key presses: {keys}; four more queries: {typing}");
        assert!(first > 0);
        assert_eq!((idle, keys, typing), (0, 0, 0));
        wheelhouse_list_free(list);
        wheelhouse_settings_free(settings);
    }
}
