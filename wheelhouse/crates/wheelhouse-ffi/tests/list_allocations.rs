//! What a list costs the Rust heap (AGENTS.md, "Allocation"): nothing in a
//! frame that only shows it, nor to fill it again once its buffers have grown.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ffi::c_void,
    mem::MaybeUninit,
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

fn counted(work: impl FnOnce()) -> u64 {
    COUNT.set(0);
    COUNTING.set(true);
    work();
    COUNTING.set(false);
    COUNT.get()
}

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

extern "C" fn saved(_: *mut c_void, name: Text, query: *mut WheelhouseSettingQuery) {
    let name = unsafe { std::slice::from_raw_parts(name.data, name.len) };
    let query = unsafe { &mut *query };
    query.levels = 1 << WHEELHOUSE_SETTING_USER;
    if name == b"panel_gap" {
        query.saved[WHEELHOUSE_SETTING_USER as usize] = text("0.1+0.1");
    }
}

unsafe fn fill(list: *mut WheelhouseList, query: &str) {
    wheelhouse_list_begin(list, text(query));
    let command = WheelhouseListItem { owner: 0, id: text("open"), label: text("Open"), about: text("Opens a file.") };
    let binding = text("Ctrl + O");
    for _ in 0..150 {
        wheelhouse_list_command(list, &command, text(""), &binding, 1);
    }
    wheelhouse_list_settings(list, text("user"), 1, saved, ptr::null_mut());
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
        let first = counted(|| fill(list, ""));
        let idle = counted(|| (0..1000).for_each(|_| show(list)));
        let keys = counted(|| (0..1000).for_each(|_| wheelhouse_list_step(list, 1, 0)));
        // Every query is no longer than the one before.
        fill(list, "o p e n");
        let typing = counted(|| ["o p e", "o p", "o", ""].map(|query| fill(list, query)).into_iter().collect());
        println!("filling it first: {first}; 1,000 idle frames: {idle}; 1,000 key presses: {keys}; four more queries: {typing}");
        assert!(first > 0);
        assert_eq!((idle, keys, typing), (0, 0, 0));
        wheelhouse_list_free(list);
    }
}
