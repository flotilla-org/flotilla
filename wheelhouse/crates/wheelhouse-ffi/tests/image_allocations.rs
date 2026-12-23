//! What wh_image_decode costs the Rust heap (AGENTS.md, "Allocation"): an
//! image refused by its header costs nothing, and a decoded one only the
//! decoder's own buffers, all freed before the call returns. Its pixels go
//! to the caller's allocator. A frame with nothing new to show does not call
//! it. Counted by this test binary's global allocator, on the measuring
//! thread only.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ffi::c_void,
    fs,
    path::Path,
    ptr,
};

use wheelhouse_ffi::*;

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
    static LIVE: Cell<i64> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as i64);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_free(layout.size() as i64);
        System.dealloc(ptr, layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as i64);
        System.alloc_zeroed(layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size as i64 - layout.size() as i64);
        System.realloc(ptr, layout, size)
    }
}

fn count(bytes: i64) {
    // At a thread's teardown the counters may be gone: nothing to count.
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = COUNT.try_with(|n| n.set(n.get() + 1));
            let _ = LIVE.try_with(|n| n.set(n.get() + bytes));
        }
    });
}

fn count_free(bytes: i64) {
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = LIVE.try_with(|n| n.set(n.get() - bytes));
        }
    });
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The heap allocations one decode made, after checking it freed them all.
fn allocations(png: &[u8], pixels: &mut [u8]) -> (u32, u64) {
    unsafe extern "C" fn into(user: *mut c_void, size: usize, _: usize) -> *mut c_void {
        let pixels = &mut *(user as *mut &mut [u8]);
        if size <= pixels.len() {
            pixels.as_mut_ptr().cast()
        } else {
            ptr::null_mut()
        }
    }
    let mut out = WhImage { width: 0, height: 0, rgba: ptr::null_mut() };
    let mut pixels = pixels;
    let alloc = WhImageAllocator { alloc: Some(into), user: (&mut pixels as *mut &mut [u8]).cast() };
    COUNT.with(|n| n.set(0));
    LIVE.with(|n| n.set(0));
    COUNTING.with(|on| on.set(true));
    let ok = unsafe { wh_image_decode(png.as_ptr(), png.len(), alloc, &mut out) };
    COUNTING.with(|on| on.set(false));
    assert_eq!(LIVE.with(Cell::get), 0, "the decoder freed what it allocated");
    (ok, COUNT.with(Cell::get))
}

fn read(path: &str) -> Vec<u8> {
    fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

#[test]
fn a_refused_image_costs_nothing_and_a_decoded_one_frees_its_buffers() {
    let mut pixels = vec![0u8; 1254 * 1254 * 4];
    let png = read("tests/image/pngsuite/basn6a08.png");
    let mut huge = png.clone();
    huge[16..20].copy_from_slice(&(WH_IMAGE_MAX_DIMENSION + 1).to_be_bytes());
    assert_eq!(allocations(&huge, &mut pixels), (0, 0));
    assert_eq!(allocations(b"not a png at all, though long enough", &mut pixels), (0, 0));

    let mut report = vec![];
    for name in ["tests/image/pngsuite/basn6a08.png", "tests/image/pngsuite/basi2c16.png", "../../data/wheelhouse-icon.png"] {
        let (ok, count) = allocations(&read(name), &mut pixels);
        assert_eq!(ok, 1, "{name}");
        // The decoder's state, its zlib window and row buffers: a handful,
        // whatever the image's size.
        assert!(count <= 16, "{name}: {count} allocations");
        report.push(format!("{name}: {count}"));
    }
    println!("allocations per decode: {}", report.join(", "));
}
