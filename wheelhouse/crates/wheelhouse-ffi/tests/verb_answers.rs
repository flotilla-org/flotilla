//! A verb run on a tables provider comes back to who asked for it, through
//! the C ABI, and a frame with none ended allocates nothing (AGENTS.md,
//! "Allocation"). Counted by this test binary's global allocator, on the
//! measuring thread.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::CStr;
use std::ptr;

use wheelhouse_ffi::tables_provider::*;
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

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

unsafe fn next(provider: *mut WheelhouseTablesProvider, closing: u32) -> Option<(u64, u64, bool, String)> {
    let mut out = VerbAnswerView { window: 0, request: 0, done: 0, why: text("") };
    (wheelhouse_tables_provider_answer(provider, closing, &mut out) == 1).then(|| {
        (out.window, out.request, out.done == 1, String::from_utf8(std::slice::from_raw_parts(out.why.data, out.why.len).to_vec()).unwrap())
    })
}

#[test]
fn a_verb_ends_once_for_who_asked_and_an_idle_frame_allocates_nothing() {
    // No Tender listens here, so nothing the provider sends is answered.
    std::env::set_var("TENDER_ROOT", std::env::temp_dir().join(format!("wh-verb-{}", std::process::id())));
    let publication = "tender/ab12:flotilla/http";
    let convoy = EntityView { provider: text("fleet"), kind: text("convoy"), id: text("convoy:c1") };
    unsafe {
        let mut status = ptr::null_mut();
        let provider = wheelhouse_tables_provider_start(text(""), text(publication), None, &mut status);
        assert!(!provider.is_null(), "{:?}", (!status.is_null()).then(|| CStr::from_ptr(status)));
        let ask = |request| {
            let (verb, reason) = (text("convoy.abandon"), text("done with"));
            wheelhouse_tables_provider_run(provider, verb, convoy, reason, 7, request)
        };
        assert_eq!((ask(1), ask(2)), (1, 1));
        for request in [1, 2] {
            let (window, asked, done, why) = next(provider, 0).expect("an answer");
            assert_eq!((window, asked, done), (7, request, false));
            assert!(why.starts_with("the fleet can't be reached (waiting: "), "{why}");
        }
        let before = COUNT.with(Cell::get);
        let mut out = VerbAnswerView { window: 0, request: 0, done: 0, why: text("") };
        for _ in 0..100 {
            assert_eq!(wheelhouse_tables_provider_answer(provider, 0, &mut out), 0);
        }
        assert_eq!(COUNT.with(Cell::get) - before, 0);
        assert_eq!(next(provider, 1), None);
        wheelhouse_tables_provider_stop(provider);

        let (verb, reason) = (text("convoy.abandon"), text(""));
        assert_eq!(wheelhouse_tables_provider_run(ptr::null_mut(), verb, convoy, reason, 7, 3), 0);
        assert_eq!(next(ptr::null_mut(), 1), None);
    }
}
