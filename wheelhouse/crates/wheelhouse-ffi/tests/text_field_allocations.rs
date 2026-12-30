//! A text field's per-frame calls through the C ABI (AGENTS.md, "Allocation"):
//! drawing it, and the system asking about it, allocate nothing while nothing
//! changes. Counted by this test binary's global allocator, on the measuring
//! thread.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    fs,
    mem::MaybeUninit,
    ptr, slice, str,
};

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

const NONE: WhTextFieldRange = WhTextFieldRange { start: usize::MAX, len: 0 };

fn text(text: &str) -> Text {
    Text { data: text.as_ptr(), len: text.len() }
}

fn range(start: usize, len: usize) -> WhTextFieldRange {
    WhTextFieldRange { start, len }
}

struct Harness {
    ctx: *mut WhText,
    field: *mut WhTextField,
}

impl Harness {
    fn new(limit: usize) -> Self {
        let ctx = wh_text_create(0);
        let font = fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/AtkinsonHyperlegibleNext-Regular.ttf")).unwrap();
        // SAFETY: ctx is live, and it copies the font.
        assert_eq!(unsafe { wh_text_register_font(ctx, font.as_ptr(), font.len(), 1) }, 1);
        Self { ctx, field: wh_text_field_create(limit) }
    }

    fn frame(&self) -> WhTextFieldFrame {
        let shape = WhTextFieldShape { family: 0, size: 12.0, weight: 400.0, line_height: 18.0, width: 300.0, break_width: 5.0 };
        let mut frame = MaybeUninit::uninit();
        // SAFETY: both handles are live; the frame is written when it returns 1.
        unsafe {
            assert_eq!(wh_text_field_frame(self.field, self.ctx, &shape, frame.as_mut_ptr()), 1);
            frame.assume_init()
        }
    }

    fn edit(&self, kind: u32, motion: u32, with: &str) -> u32 {
        let edit = WhTextFieldEdit { kind, motion, extend: 0, text: text(with), x: 0.0, y: 0.0 };
        // SAFETY: both handles are live.
        unsafe { wh_text_field_edit(self.field, self.ctx, &edit) }
    }

    fn state(&self) -> WhTextFieldState {
        let mut state = MaybeUninit::uninit();
        // SAFETY: the field is live; the state is written when it returns 1.
        unsafe {
            assert_eq!(wh_text_field_state(self.field, state.as_mut_ptr()), 1);
            state.assume_init()
        }
    }

    fn text(&self) -> &str {
        read(unsafe { wh_text_field_text(self.field) })
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        // SAFETY: each is live, and freed once.
        unsafe {
            wh_text_field_free(self.field);
            wh_text_free(self.ctx);
        }
    }
}

fn read<'a>(text: Text) -> &'a str {
    // SAFETY: the field's text, which the test does not change while it reads.
    unsafe { str::from_utf8(slice::from_raw_parts(text.data, text.len)).unwrap() }
}

#[test]
fn an_idle_fields_frame_allocates_nothing() {
    let h = Harness::new(1 << 20);
    h.edit(WH_TEXT_FIELD_PASTE, 0, &"The names in it should wrap instead of being cut off.\n".repeat(200));
    // SAFETY: the field is live.
    unsafe { wh_text_field_mark(h.field, text("日本語"), range(0, 3), range(0, 2), NONE) };
    let frame = || {
        let drawn = h.frame();
        assert_eq!((drawn.marked_count, drawn.clause_count), (1, 1));
        let state = h.state();
        let mut rect = MaybeUninit::uninit();
        // SAFETY: both handles are live.
        unsafe {
            assert_eq!(wh_text_field_rect(h.field, h.ctx, range(state.len, 0), rect.as_mut_ptr(), ptr::null_mut()), 1);
            assert_eq!(read(wh_text_field_substring(h.field, state.marked, ptr::null_mut())), "日本語");
            wh_text_field_index_at(h.field, h.ctx, 10.0, 10.0);
            wh_text_field_text(h.field);
        }
    };
    frame();
    let idle: Vec<u64> = (0..200).map(|_| allocations(frame)).collect();
    h.edit(WH_TEXT_FIELD_FINISH, 0, "");
    h.frame();
    let typed = allocations(|| {
        h.edit(WH_TEXT_FIELD_TYPE, 0, "x");
        h.frame();
    });
    eprintln!(
        "a text field's frame through the C ABI: {:?} allocations at most idle, {typed} for a keystroke in 200 lines",
        idle.iter().max()
    );
    assert!(idle.iter().all(|&n| n == 0), "an idle field's frame allocated: {idle:?}");
}

#[test]
fn the_system_counts_in_utf16() {
    let h = Harness::new(64);
    h.edit(WH_TEXT_FIELD_PASTE, 0, "👩é日");
    // SAFETY: the field is live.
    unsafe {
        assert_eq!((h.state().len, h.state().selected.start, h.state().marked.start), (4, 4, usize::MAX));
        let mut actual = NONE;
        assert_eq!(read(wh_text_field_substring(h.field, range(2, 100), &mut actual)), "é日");
        assert_eq!((actual.start, actual.len), (2, 2));
        // Half of a surrogate pair is none of it.
        assert_eq!(read(wh_text_field_substring(h.field, range(0, 1), &mut actual)), "");
        assert_eq!(wh_text_field_insert(h.field, text("e"), range(2, 1)), WH_TEXT_FIELD_DONE);
        assert_eq!(h.text(), "👩e日");
        assert_eq!(wh_text_field_mark(h.field, text("👩n"), range(2, 1), NONE, NONE), WH_TEXT_FIELD_DONE);
        assert_eq!((h.state().marked.start, h.state().marked.len, h.state().selected.start), (3, 3, 5));
        assert_eq!(h.edit(WH_TEXT_FIELD_PASTE, 0, &"x".repeat(64)), WH_TEXT_FIELD_TOO_LONG);
        assert_eq!(h.text(), "👩e👩n日");
    }
}
