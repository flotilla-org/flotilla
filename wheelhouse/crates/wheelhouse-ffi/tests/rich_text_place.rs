//! A Rich Text View's placement, one wheelhouse_rich_text_place call a
//! frame (flotilla#5059): it does what the host's loop over
//! wheelhouse_rich_text_window, _set_height, _anchor, _set_anchor_text and
//! _relayout_anchor did, transcribed here as the reference, and allocates
//! nothing on an idle frame (AGENTS.md, "Allocation"). Counted by this test
//! binary's global allocator, on the measuring thread only.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ffi::c_void,
    ptr, slice,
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
    // At a thread's teardown the counters may be gone: nothing to count.
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = COUNT.try_with(|n| n.set(n.get() + 1));
        }
    });
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations<T>(f: impl FnOnce() -> T) -> (T, u64) {
    COUNT.with(|n| n.set(0));
    COUNTING.with(|on| on.set(true));
    let out = f();
    COUNTING.with(|on| on.set(false));
    (out, COUNT.with(Cell::get))
}

const WIDTH: f32 = 400.0;
const LINE: f32 = 10.0;
/// Where a Block's text starts below its top, as a host's padding has it.
const PAD: f32 = 3.0;

/// A stand-in for the host's layouts: each Block a few lines, as many as
/// its key and the layout generation say; a new generation is the host
/// laying everything out anew (a new font, say).
struct Host {
    generation: u64,
    lines: Vec<WheelhouseRichLine>,
    /// Entries measured, and lines read.
    calls: u64,
    /// Batches of heights asked for across the ABI.
    batches: u64,
}

impl Host {
    fn new() -> Host {
        Host { generation: 0, lines: Vec::with_capacity(16), calls: 0, batches: 0 }
    }
    fn line_count(&self, key: u64) -> u64 {
        1 + key.wrapping_mul(7).wrapping_add(self.generation * 3) % 5
    }
    fn height(&mut self, key: u64, part: u32) -> f32 {
        self.calls += 1;
        match part {
            WHEELHOUSE_RICH_PART_BLOCK => self.line_count(key) as f32 * LINE + 2.0 * PAD,
            WHEELHOUSE_RICH_PART_HEADER => 14.0,
            _ => 4.0,
        }
    }
    fn fill_lines(&mut self, key: u64) -> u64 {
        self.calls += 1;
        let n = self.line_count(key);
        self.lines.clear();
        self.lines.extend((0..n).map(|i| WheelhouseRichLine { start: i as u32 * 13, top: PAD + i as f32 * LINE }));
        self.generation + 1
    }
}

unsafe extern "C" fn host_heights(user: *mut c_void, entries: *const WheelhouseRichWindowEntry, count: usize, heights: *mut f32) {
    let host = &mut *(user as *mut Host);
    host.batches += 1;
    let entries = slice::from_raw_parts(entries, count);
    let heights = slice::from_raw_parts_mut(heights, count);
    for (e, h) in entries.iter().zip(heights) {
        *h = host.height(e.key, e.part);
    }
}

unsafe extern "C" fn host_lines(
    user: *mut c_void,
    key: u64,
    lines: *mut *const WheelhouseRichLine,
    count: *mut usize,
    stamp: *mut u64,
) -> u32 {
    let host = &mut *(user as *mut Host);
    *stamp = host.fill_lines(key);
    *lines = host.lines.as_ptr();
    *count = host.lines.len();
    1
}

/// A Window as the host copies it, to compare.
#[derive(Debug, PartialEq)]
struct Placed {
    top: f64,
    viewport: f64,
    total: f64,
    at_end: u32,
    new_count: u32,
    entries: Vec<(u64, u32, u32, f64, f32)>,
}

unsafe fn placed(w: &WheelhouseRichWindow) -> Placed {
    let entries = if w.entry_count == 0 { &[][..] } else { slice::from_raw_parts(w.entries, w.entry_count) };
    Placed {
        top: w.top,
        viewport: w.viewport,
        total: w.total,
        at_end: w.at_end,
        new_count: w.new_count,
        entries: entries.iter().map(|e| (e.key, e.part, e.measured, e.top, e.height)).collect(),
    }
}

fn empty_window() -> WheelhouseRichWindow {
    WheelhouseRichWindow { top: 0.0, viewport: 0.0, total: 0.0, at_end: 0, new_count: 0, entries: ptr::null(), entry_count: 0 }
}

fn no_anchor() -> WheelhouseRichAnchor {
    WheelhouseRichAnchor { key: 0, part: 0, position: 0, byte: 0, line_offset: 0.0, fraction: 0.0, viewport_offset: 0.0 }
}

/// The host's placement before #5059 (uishell_rt_place), transcribed: what
/// it kept between frames, and the calls it made into the core. Its
/// buffers are reused, as the host's arena was, so what it allocates is the
/// core's.
#[derive(Default)]
struct Reference {
    held: Option<(u64, u32)>,
    held_stamp: u64,
    calls: u64,
    window: Option<WheelhouseRichWindow>,
    entries: Vec<WheelhouseRichWindowEntry>,
    lines: Vec<WheelhouseRichLine>,
}

impl Reference {
    unsafe fn place(&mut self, h: *mut WheelhouseRichText, sub: u64, host: &mut Host) -> Placed {
        self.run(h, sub, host);
        let w = WheelhouseRichWindow { entries: self.entries.as_ptr(), entry_count: self.entries.len(), ..self.window.unwrap() };
        placed(&w)
    }

    unsafe fn run(&mut self, h: *mut WheelhouseRichText, sub: u64, host: &mut Host) {
        let mut error = ptr::null_mut();
        let mut w = empty_window();
        for _ in 0..8 {
            assert_eq!(wheelhouse_rich_text_window(h, sub, &mut w, &mut error), 1);
            self.calls += 1;
            self.entries.clear();
            self.entries.extend_from_slice(slice::from_raw_parts(w.entries, w.entry_count));
            let mut changed = false;
            for e in &self.entries {
                let height = host.height(e.key, e.part);
                if e.measured == 0 || (height - e.height).abs() > 0.25 {
                    changed |= wheelhouse_rich_text_set_height(h, sub, e.key, e.part, height, WIDTH, &mut error) == 1;
                    self.calls += 1;
                }
            }
            if !changed {
                break;
            }
        }
        self.window = Some(w);
        let mut anchor = no_anchor();
        let has = wheelhouse_rich_text_anchor(h, sub, &mut anchor, &mut error) == 1;
        self.calls += 1;
        if has && anchor.position == WHEELHOUSE_RICH_POSITION_TEXT {
            if let Some(p) = self.entries.iter().find(|e| e.key == anchor.key && e.part == WHEELHOUSE_RICH_PART_BLOCK) {
                let stamp = host.fill_lines(anchor.key);
                self.lines.clear();
                self.lines.extend_from_slice(&host.lines);
                let lines = &self.lines;
                if !lines.is_empty() {
                    if self.held == Some((anchor.key, anchor.byte)) && self.held_stamp != stamp {
                        let line = lines.iter().rev().find(|l| l.start <= anchor.byte).unwrap_or(&lines[0]);
                        wheelhouse_rich_text_relayout_anchor(h, sub, line.top, &mut error);
                        self.calls += 1;
                    } else {
                        let depth = (w.top + anchor.viewport_offset - p.top) as f32;
                        let line = lines.iter().rev().find(|l| l.top <= depth).unwrap_or(&lines[0]);
                        if line.start != anchor.byte || ((depth - anchor.line_offset) - line.top).abs() > 0.25 {
                            wheelhouse_rich_text_set_anchor_text(h, sub, line.start, line.top, &mut error);
                            self.calls += 1;
                        }
                    }
                    wheelhouse_rich_text_anchor(h, sub, &mut anchor, &mut error);
                    self.calls += 1;
                    self.held_stamp = stamp;
                }
            }
        }
        assert!(error.is_null());
        self.held = has.then_some((anchor.key, anchor.byte));
    }
}

unsafe fn place(h: *mut WheelhouseRichText, sub: u64, host: &mut Host, w: &mut WheelhouseRichWindow) -> u32 {
    let mut error = ptr::null_mut();
    let measure = WheelhouseRichMeasure { user: host as *mut Host as *mut c_void, heights: Some(host_heights), lines: Some(host_lines) };
    let ok = wheelhouse_rich_text_place(h, sub, WIDTH, &measure, w, &mut error);
    assert!(error.is_null());
    ok
}

unsafe fn open(seed: u64, lines: usize, viewport: f64) -> (*mut WheelhouseRichText, u64) {
    let mut error = ptr::null_mut();
    let mut markdown = Bytes { data: ptr::null_mut(), len: 0 };
    assert_eq!(wheelhouse_rich_text_generate(seed, lines, &mut markdown, &mut error), 1);
    let h = wheelhouse_rich_text_open(Text { data: markdown.data, len: markdown.len }, &mut error);
    wheelhouse_bytes_free(markdown);
    assert!(error.is_null() && !h.is_null());
    let mut sub = 0;
    assert_eq!(wheelhouse_rich_text_subscribe(h, &mut sub, &mut error), 1);
    assert_eq!(wheelhouse_rich_text_set_metrics(h, sub, WIDTH, LINE, 40.0, &mut error), 1);
    assert_eq!(wheelhouse_rich_text_set_viewport(h, sub, viewport, &mut error), 1);
    (h, sub)
}

/// What happens between frames.
#[derive(Debug, Clone, Copy)]
enum Step {
    Scroll(i64),
    Relayout,
    ToEnd,
    Viewport(u32),
    Idle,
}

unsafe fn apply(h: *mut WheelhouseRichText, sub: u64, host: &mut Host, step: Step) {
    let mut error = ptr::null_mut();
    match step {
        Step::Scroll(d) => assert_eq!(wheelhouse_rich_text_scroll_by(h, sub, d as f64, &mut error), 1),
        Step::Relayout => host.generation += 1,
        Step::ToEnd => assert_eq!(wheelhouse_rich_text_scroll_to_end(h, sub, &mut error), 1),
        Step::Viewport(v) => assert_eq!(wheelhouse_rich_text_set_viewport(h, sub, v as f64, &mut error), 1),
        Step::Idle => {}
    }
}

/// Frame by frame through scrolls, new layouts and resizes, one call
/// places the Window where the old loop did, and leaves the Scroll Anchor
/// as it did.
#[hegel::test(test_cases = 120)]
fn one_place_call_does_what_the_hosts_loop_did(tc: hegel::TestCase) {
    use hegel::generators as gs;
    unsafe {
        let seed = tc.draw(gs::integers::<u64>().max_value(1000));
        let lines = tc.draw(gs::integers::<usize>().min_value(5).max_value(300));
        let viewport = tc.draw(gs::integers::<u32>().min_value(20).max_value(400)) as f64;
        let (old, old_sub) = open(seed, lines, viewport);
        let (new, new_sub) = open(seed, lines, viewport);
        let (mut old_host, mut new_host) = (Host::new(), Host::new());
        let mut reference = Reference::default();
        let mut w = empty_window();
        for frame in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(12)) {
            let step = match tc.draw(gs::integers::<u8>().max_value(5)) {
                0 => Step::Scroll(tc.draw(gs::integers::<i64>().min_value(-600).max_value(600))),
                1 => Step::Relayout,
                2 => Step::ToEnd,
                3 => Step::Viewport(tc.draw(gs::integers::<u32>().min_value(20).max_value(400))),
                _ => Step::Idle,
            };
            apply(old, old_sub, &mut old_host, step);
            apply(new, new_sub, &mut new_host, step);
            let want = reference.place(old, old_sub, &mut old_host);
            assert_eq!(place(new, new_sub, &mut new_host, &mut w), 1);
            assert_eq!(placed(&w), want, "frame {frame} after {step:?}");
            let mut error = ptr::null_mut();
            let (mut a, mut b) = (no_anchor(), no_anchor());
            let has_a = wheelhouse_rich_text_anchor(old, old_sub, &mut a, &mut error);
            let has_b = wheelhouse_rich_text_anchor(new, new_sub, &mut b, &mut error);
            assert_eq!(has_a, has_b);
            assert_eq!(
                (a.key, a.part, a.position, a.byte, a.line_offset, a.fraction, a.viewport_offset),
                (b.key, b.part, b.position, b.byte, b.line_offset, b.fraction, b.viewport_offset),
                "frame {frame} after {step:?}"
            );
        }
        wheelhouse_rich_text_free(old);
        wheelhouse_rich_text_free(new);
    }
}

/// Before: the host's loop's calls into the core, and after, one call and
/// the core's calls back to the host; neither the placement nor the plain
/// window allocates on an idle frame, nor after a scroll once its buffers
/// have grown.
#[test]
fn a_frames_placement_is_one_call_that_allocates_nothing_when_idle() {
    unsafe {
        let (old, old_sub) = open(7, 400, 300.0);
        let (new, new_sub) = open(7, 400, 300.0);
        let (mut old_host, mut new_host) = (Host::new(), Host::new());
        let mut reference = Reference::default();
        let mut w = empty_window();
        let mut error = ptr::null_mut();
        // Settle, a third of the way down: every entry shown is measured.
        for (h, sub) in [(old, old_sub), (new, new_sub)] {
            assert_eq!(wheelhouse_rich_text_scroll_by(h, sub, 2000.0, &mut error), 1);
        }
        for _ in 0..3 {
            reference.place(old, old_sub, &mut old_host);
            place(new, new_sub, &mut new_host, &mut w);
        }

        reference.calls = 0;
        old_host.calls = 0;
        let (_, old_idle) = allocations(|| reference.run(old, old_sub, &mut old_host));
        let (old_calls, old_callbacks) = (reference.calls, old_host.calls);
        (new_host.calls, new_host.batches) = (0, 0);
        let (_, idle) = allocations(|| place(new, new_sub, &mut new_host, &mut w));
        let (idle_measures, idle_batches) = (new_host.calls, new_host.batches);
        let entries = w.entry_count;
        let (_, window_idle) = allocations(|| wheelhouse_rich_text_window(new, new_sub, &mut w, &mut error));

        // A new layout: every height measured again.
        for (h, sub, host) in [(old, old_sub, &mut old_host), (new, new_sub, &mut new_host)] {
            host.generation += 1;
            assert_eq!(wheelhouse_rich_text_scroll_by(h, sub, 37.0, &mut error), 1);
        }
        reference.calls = 0;
        old_host.calls = 0;
        let (_, relayout_old) = allocations(|| reference.run(old, old_sub, &mut old_host));
        let (relayout_calls, relayout_old_callbacks) = (reference.calls, old_host.calls);
        (new_host.calls, new_host.batches) = (0, 0);
        let (_, relayout) = allocations(|| place(new, new_sub, &mut new_host, &mut w));
        let (relayout_measures, relayout_batches) = (new_host.calls, new_host.batches);
        // And a scroll, the buffers grown.
        assert_eq!(wheelhouse_rich_text_scroll_by(new, new_sub, 400.0, &mut error), 1);
        place(new, new_sub, &mut new_host, &mut w);
        assert_eq!(wheelhouse_rich_text_scroll_by(new, new_sub, 400.0, &mut error), 1);
        let (_, scrolled) = allocations(|| place(new, new_sub, &mut new_host, &mut w));

        println!(
            "rich text place, {entries} entries (measures and line reads are the host's own work): \
             idle frame before {old_calls} calls into the core, {old_callbacks} measures, {old_idle} allocations; \
             after 1 call and {idle_batches} height batches back, {idle_measures} measures, {idle} allocations; window alone {window_idle}. \
             New layout: before {relayout_calls} calls, {relayout_old_callbacks} measures, {relayout_old} allocations; \
             after 1 call and {relayout_batches} height batches back, {relayout_measures} measures, {relayout} allocations; scrolled {scrolled}"
        );
        assert!(error.is_null());
        assert_eq!((idle, window_idle, scrolled), (0, 0, 0));
        assert_eq!(relayout, 0, "a new width's tag is the only allocation, and this is the same width");
        wheelhouse_rich_text_free(old);
        wheelhouse_rich_text_free(new);
    }
}
