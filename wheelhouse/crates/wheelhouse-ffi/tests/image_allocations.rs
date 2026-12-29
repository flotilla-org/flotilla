//! What wh_image_decode costs the Rust heap (AGENTS.md, "Allocation"): an
//! image refused by its header costs nothing, and a decoded one only the
//! decoder's own buffers, all freed before the call returns. Its pixels go
//! to the caller's allocator. A frame with nothing new to show does not call
//! it. Counted by this test binary's global allocator, on the measuring
//! thread only.
use std::{ffi::c_void, fs, path::Path, ptr};

use wheelhouse_ffi::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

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
    let (ok, counts) = rigging_alloc::counted(|| unsafe { wh_image_decode(png.as_ptr(), png.len(), alloc, &mut out) });
    assert_eq!(counts.live_bytes(), 0, "the decoder freed what it allocated");
    (ok, counts.allocations)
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
