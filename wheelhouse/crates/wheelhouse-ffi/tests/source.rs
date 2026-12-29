//! A View's source across the C ABI: what is written, how long it was, and
//! what a frame's reads cost the Rust heap (AGENTS.md, "Allocation").
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use wheelhouse_ffi::*;

struct Counting;

thread_local! {
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNT.try_with(|n| n.set(n.get() + 1));
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn text(text: &str) -> Text {
    Text { data: text.as_ptr(), len: text.len() }
}

fn read<'a>(expression: &str, out: &'a mut [u8]) -> (u32, usize, &'a [u8]) {
    let mut len = 0;
    let kind = unsafe { wheelhouse_source_read(text(expression), out.as_mut_ptr(), out.len(), &mut len) };
    (kind, len, &out[..len.min(out.len())])
}

#[test]
fn a_source_is_written_to_the_callers_buffer_and_never_past_it() {
    let path = "/a \"b\"\n.c";
    let size = unsafe { wheelhouse_source_of_file(text(path), std::ptr::null_mut(), 0) };
    let mut written = vec![0; size];
    assert_eq!(unsafe { wheelhouse_source_of_file(text(path), written.as_mut_ptr(), size) }, size);
    let expression = std::str::from_utf8(&written).unwrap();

    let (mut whole, mut short) = ([0; 64], [0xaa; 5]);
    assert_eq!(read(expression, &mut whole), (WHEELHOUSE_SOURCE_FILE, path.len(), path.as_bytes()));
    assert_eq!(read(expression, &mut short[..4]), (WHEELHOUSE_SOURCE_FILE, path.len(), &path.as_bytes()[..4]));
    assert_eq!(short[4], 0xaa);
    assert_eq!(read("folder:\"/a\"", &mut whole), (WHEELHOUSE_SOURCE_FOLDER, 2, b"/a".as_slice()));
    assert_eq!(read("query:commands", &mut whole), (WHEELHOUSE_SOURCE_QUERY, 8, b"commands".as_slice()));
    assert_eq!(read("query:output", &mut whole), (WHEELHOUSE_SOURCE_QUERY, 6, b"output".as_slice()));
    assert_eq!(read("1 + 1", &mut whole), (WHEELHOUSE_SOURCE_NONE, 0, b"".as_slice()));

    let before = COUNT.get();
    for _ in 0..1000 {
        read(expression, &mut whole);
        read("query:output", &mut whole);
    }
    assert_eq!(COUNT.get() - before, 0);
}
