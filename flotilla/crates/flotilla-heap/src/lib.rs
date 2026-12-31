//! The allocator flotillad runs on, and what it says of itself.
//!
//! On Linux with glibc this links tcmalloc (gperftools') into the program, where it takes the place
//! of `malloc` and `free` for all of it: Rust's system allocator, and so what `rigging-alloc` counts
//! and records, and C code such as SQLite. glibc's own keeps several times what the daemon uses
//! (#5997). Elsewhere the platform's allocator stays, and says nothing here.
#![deny(clippy::undocumented_unsafe_blocks)]

/// The memory the allocator has from the system for the program's blocks, without its own tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heap {
    /// In blocks given out and not freed, each as large as the allocator made it.
    pub in_use: u64,
    /// Freed or not yet given out, and not given back to the system.
    pub free: u64,
}

/// What the allocator holds now, where it is one this crate links.
pub fn heap() -> Option<Heap> {
    linked::heap()
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod linked {
    use super::Heap;
    use std::ffi::{c_char, c_int, c_void, CStr};

    unsafe extern "C" {
        fn MallocExtension_GetNumericProperty(property: *const c_char, value: *mut usize) -> c_int;
        fn tc_malloc(size: usize) -> *mut c_void;
    }

    /// Of the object that defines `malloc` and all that goes with it, which this links.
    #[used]
    static MALLOC: unsafe extern "C" fn(usize) -> *mut c_void = tc_malloc;

    fn property(name: &CStr) -> Option<u64> {
        let mut value = 0;
        // Safety: a C string, and a place for the one number written.
        let known = unsafe { MallocExtension_GetNumericProperty(name.as_ptr(), &mut value) };
        (known != 0).then_some(value as u64)
    }

    pub(super) fn heap() -> Option<Heap> {
        let in_use = property(c"generic.current_allocated_bytes")?;
        let given_back = property(c"tcmalloc.pageheap_unmapped_bytes")?;
        let addresses = property(c"generic.heap_size")?;
        // Read one after another, while other threads allocate.
        Some(Heap { in_use, free: addresses.saturating_sub(given_back).saturating_sub(in_use) })
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
mod linked {
    pub(super) fn heap() -> Option<super::Heap> {
        None
    }
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;
    use std::hint::black_box;

    // One test, as the figures are the whole process's: the program's blocks are the linked
    // allocator's, small and large, and so are those of C code and of the C library itself.
    #[test]
    fn what_the_program_holds_is_in_use() {
        const EACH: usize = 1000;
        const BLOCKS: usize = 64 * 1024;
        let before = heap().expect("figures");
        let small: Vec<Vec<u8>> = black_box((0..BLOCKS).map(|_| vec![1; EACH]).collect());
        let with_small = heap().expect("figures");
        assert!(with_small.in_use >= before.in_use + (EACH * BLOCKS) as u64, "{before:?} {with_small:?}");
        let large = black_box(vec![1_u8; EACH * BLOCKS]);
        let with_both = heap().expect("figures");
        assert!(with_both.in_use >= with_small.in_use + (EACH * BLOCKS) as u64, "{with_small:?} {with_both:?}");
        drop((small, large));
        let after = heap().expect("figures");
        assert!(after.in_use < with_small.in_use, "{with_both:?} {after:?}");
        assert!(after.free < before.free + (EACH * BLOCKS) as u64, "given back: {before:?} {after:?}");

        unsafe extern "C" {
            fn strndup(text: *const std::ffi::c_char, size: usize) -> *mut std::ffi::c_char;
            fn free(block: *mut std::ffi::c_void);
        }
        const LONG: usize = 64 * 1024 * 1024;
        let text = std::ffi::CString::new(vec![b'a'; LONG]).expect("no zero in it");
        let before_copy = heap().expect("figures");
        // Safety: a C string, and freed once.
        let copy = black_box(unsafe { strndup(text.as_ptr(), LONG) });
        let with = heap().expect("figures");
        // Safety: as above.
        unsafe { free(copy.cast()) };
        assert!(with.in_use >= before_copy.in_use + LONG as u64, "{before_copy:?} {with:?}");
    }
}
