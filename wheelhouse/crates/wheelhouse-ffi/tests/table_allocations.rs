//! A table View's per-frame text (AGENTS.md, "Allocation"; flotilla#5059):
//! the cells and headers a frame draws come in one wheelhouse_table_window
//! call, which allocates nothing on an idle frame, where reading them a
//! cell at a time (wheelhouse_table_cell, wheelhouse_table_header) made a
//! String each. Counted by this test binary's global allocator, on the
//! measuring thread only, as a C host drives it: frame, Snapshot, text.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    mem::MaybeUninit,
    slice,
};

use binnacle_core::{Action, Axis};
use binnacle_ffi::{binnacle_grid_snapshot, BinnacleAxisSnapshot, BinnacleSnapshot};
use wheelhouse_ffi::tables::*;
use wheelhouse_ffi::Text;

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

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

const WIDTH: f32 = 900.0;
const HEIGHT: f32 = 600.0;

/// The items a host passes for an axis: its Snapshot's strip.
unsafe fn items(axis: &BinnacleAxisSnapshot, out: &mut Vec<WheelhouseTableItem>) {
    out.clear();
    let strip = if axis.strip_len == 0 { &[][..] } else { slice::from_raw_parts(axis.strip, axis.strip_len) };
    out.extend(strip.iter().map(|s| WheelhouseTableItem { key: s.key, position: s.position, has_key: s.has_key }));
}

/// The frame a C host starts before it draws: the table's frame, then the
/// Grid's Snapshot, and the strip's items into reused buffers.
unsafe fn start(table: *mut WheelhouseTable, now: u64, rows: &mut Vec<WheelhouseTableItem>, cols: &mut Vec<WheelhouseTableItem>) {
    wheelhouse_table_frame(table, WIDTH, HEIGHT, now);
    let mut snap = MaybeUninit::<BinnacleSnapshot>::zeroed();
    assert_eq!(binnacle_grid_snapshot(wheelhouse_table_grid(table), snap.as_mut_ptr()), 1);
    let snap = snap.assume_init();
    items(&snap.axes[0], rows);
    items(&snap.axes[1], cols);
}

/// The old draw: a call per cell and per header. Returns the calls made.
unsafe fn per_cell(table: *mut WheelhouseTable, rows: &[WheelhouseTableItem], cols: &[WheelhouseTableItem]) -> u64 {
    let mut calls = 0;
    for r in rows.iter().filter(|r| r.has_key != 0) {
        for c in cols.iter().filter(|c| c.has_key != 0) {
            let mut align = 0;
            wheelhouse_table_cell(table, r.key, c.key, &mut align);
            calls += 1;
        }
    }
    for (axis, items) in [(0, rows), (1, cols)] {
        for item in items.iter().filter(|i| i.has_key != 0) {
            wheelhouse_table_header(table, axis, item.key, item.position);
            calls += 1;
        }
    }
    calls
}

unsafe fn window(table: *mut WheelhouseTable, rows: &[WheelhouseTableItem], cols: &[WheelhouseTableItem]) -> WheelhouseTableWindow {
    wheelhouse_table_window(table, rows.as_ptr(), rows.len(), cols.as_ptr(), cols.len())
}

unsafe fn read(t: Text) -> String {
    String::from_utf8(slice::from_raw_parts(t.data, t.len).to_vec()).unwrap()
}

/// The window's cell texts, row by row.
unsafe fn texts(table: *mut WheelhouseTable, rows: &[WheelhouseTableItem], cols: &[WheelhouseTableItem]) -> Vec<String> {
    let w = window(table, rows, cols);
    slice::from_raw_parts(w.cells, w.rows_len * w.cols_len).iter().map(|c| read(c.text)).collect()
}

/// What each cell says alone, as texts has them.
unsafe fn current(table: *mut WheelhouseTable, rows: &[WheelhouseTableItem], cols: &[WheelhouseTableItem]) -> Vec<String> {
    let mut out = vec![];
    for r in rows {
        for c in cols {
            let keyed = r.has_key != 0 && c.has_key != 0;
            out.push(if keyed { read(wheelhouse_table_cell(table, r.key, c.key, std::ptr::null_mut())) } else { String::new() });
        }
    }
    out
}

/// What one frame's text costs each way, idle and after a scroll.
struct Costs {
    cells: usize,
    /// The table's frame and the Grid's Snapshot, the same either way.
    frame: u64,
    snapshot: u64,
    calls_before: u64,
    idle_before: u64,
    idle_after: u64,
    scrolled_before: u64,
    scrolled_after: u64,
}

unsafe fn costs(name: &str) -> Costs {
    let table = wheelhouse_table_open(text(name), 20.0, 8.0, 0, None);
    assert!(!table.is_null(), "{name}");
    let (mut rows, mut cols) = (Vec::with_capacity(256), Vec::with_capacity(256));
    // Settle: the first frames ask for and fill the Windows.
    for _ in 0..4 {
        start(table, 0, &mut rows, &mut cols);
    }
    window(table, &rows, &cols);
    let cells = rows.len() * cols.len();
    let (_, frame) = allocations(|| wheelhouse_table_frame(table, WIDTH, HEIGHT, 0));
    let ((), snapshot) = allocations(|| {
        let mut snap = MaybeUninit::<BinnacleSnapshot>::zeroed();
        binnacle_grid_snapshot(wheelhouse_table_grid(table), snap.as_mut_ptr());
    });

    let (calls_before, idle_before) = allocations(|| per_cell(table, &rows, &cols));
    let (w, idle_after) = allocations(|| window(table, &rows, &cols));
    assert_eq!((w.rows_len, w.cols_len), (rows.len(), cols.len()));

    // A scroll: other rows, read anew.
    let grid = (*wheelhouse_table_grid(table)).grid_mut();
    grid.action(Action::ScrollBy { axis: Axis::Rows, items: 7 });
    start(table, 0, &mut rows, &mut cols);
    let ((), scrolled_before) = allocations(|| {
        per_cell(table, &rows, &cols);
    });
    let before = texts(table, &rows, &cols);
    grid.action(Action::ScrollBy { axis: Axis::Rows, items: 7 });
    start(table, 0, &mut rows, &mut cols);
    let (_, scrolled_after) = allocations(|| window(table, &rows, &cols));
    let after = texts(table, &rows, &cols);
    assert_ne!(after, before, "a scroll shows other rows");
    assert_eq!(after, current(table, &rows, &cols), "read anew");
    wheelhouse_table_free(table);
    Costs { cells, frame, snapshot, calls_before, idle_before, idle_after, scrolled_before, scrolled_after }
}

// Before: a call per cell and header, a String each. After: one call, and
// no allocation on an idle frame or, its buffers grown, after a scroll.
#[test]
fn a_frames_table_text_is_one_call_that_allocates_nothing_when_idle() {
    unsafe {
        for name in ["records", "huge"] {
            let c = costs(name);
            println!(
                "{name}: {} cells; idle frame {} allocations, Snapshot {}; text before {} calls, {} allocations idle, {} scrolled; \
                 after 1 call, {} allocations idle, {} scrolled",
                c.cells, c.frame, c.snapshot, c.calls_before, c.idle_before, c.scrolled_before, c.idle_after, c.scrolled_after
            );
            assert!(c.cells > 100, "{name} fills a screen");
            assert!(c.idle_before > 0, "{name}: the per-cell reads allocated");
            assert_eq!((c.idle_after, c.scrolled_after), (0, 0), "{name}");
        }
    }
}

/// A frame's question of what is selected costs nothing until it changes.
#[test]
fn an_unchanged_selection_is_polled_without_allocating() {
    unsafe {
        let table = wheelhouse_table_open(text("records"), 20.0, 8.0, 0, None);
        let (mut rows, mut cols) = (Vec::with_capacity(256), Vec::with_capacity(256));
        let frame = |table| {
            let changed = wheelhouse_table_poll_selection(table);
            let mut selection = MaybeUninit::<WheelhouseTableSelection>::uninit();
            (changed, wheelhouse_table_selection(table, selection.as_mut_ptr()))
        };
        start(table, 0, &mut rows, &mut cols);
        wheelhouse_table_select(table, text("row:1"));
        assert_eq!(frame(table), (1, 1));
        let ((), idle) = allocations(|| (0..1000).for_each(|_| assert_eq!(frame(table), (0, 1))));
        wheelhouse_table_select(table, text("row:2"));
        let (moved, busy) = allocations(|| frame(table));
        println!("selection: 1000 idle frames {idle} allocations, one change {busy}");
        assert_eq!((moved, idle), ((1, 1), 0));
        wheelhouse_table_free(table);
    }
}

/// A frame where nothing changed returns the text it returned before; a
/// live table's tick reads it anew, as each cell now says.
#[test]
fn the_window_is_read_again_only_when_the_table_changes() {
    unsafe {
        let table = wheelhouse_table_open(text("live"), 20.0, 8.0, 0, None);
        let (mut rows, mut cols) = (vec![], vec![]);
        let mut now = 1_000_000;
        start(table, now, &mut rows, &mut cols);
        let first = texts(table, &rows, &cols);
        start(table, now, &mut rows, &mut cols);
        let (_, idle) = allocations(|| window(table, &rows, &cols));
        assert_eq!((texts(table, &rows, &cols), idle), (first.clone(), 0), "idle: the same text");
        let wake = wheelhouse_table_frame(table, WIDTH, HEIGHT, now);
        assert_ne!(wake, WHEELHOUSE_TABLE_NEVER);
        now += wake;
        start(table, now, &mut rows, &mut cols);
        let ticked = texts(table, &rows, &cols);
        assert_ne!(ticked, first, "a tick moves the prices");
        assert_eq!(ticked, current(table, &rows, &cols), "a tick: read anew");
        wheelhouse_table_free(table);
    }
}

/// Every cell and header the window returns is what a call for it alone
/// returns, keyless items empty, for the canned tables and given cells,
/// wherever they scroll.
#[hegel::test(test_cases = 60)]
fn the_window_says_what_each_cell_says(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let given = ["name", "crew", "port", "Kestrel", "4", "Hull", "Tern", "", "Leith", "Gannet", "12"];
    unsafe {
        let choice = tc.draw(gs::integers::<u8>().max_value(2));
        let table = match choice {
            0 => wheelhouse_table_open(text("records"), 20.0, 8.0, 0, None),
            1 => wheelhouse_table_open(text("huge"), 20.0, 8.0, 0, None),
            _ => {
                let cells: Vec<Text> = given.iter().map(|s| text(s)).chain([text("")]).collect();
                wheelhouse_table_open_cells(cells.as_ptr(), 3, 4, [0, 1, 0].as_ptr(), 20.0, 8.0)
            }
        };
        let (mut rows, mut cols) = (vec![], vec![]);
        start(table, 0, &mut rows, &mut cols);
        for _ in 0..tc.draw(gs::integers::<u8>().max_value(4)) {
            let axis = if tc.draw(gs::booleans()) { Axis::Rows } else { Axis::Cols };
            let items = tc.draw(gs::integers::<i64>().min_value(-50).max_value(500));
            (*wheelhouse_table_grid(table)).grid_mut().action(Action::ScrollBy { axis, items });
            start(table, 0, &mut rows, &mut cols);
        }
        // Some items not filled yet, as a strip has them while loading.
        if !rows.is_empty() && tc.draw(gs::booleans()) {
            rows[0].has_key = 0;
        }
        let w = window(table, &rows, &cols);
        let cells = slice::from_raw_parts(w.cells, w.rows_len * w.cols_len);
        for (r, row) in rows.iter().enumerate() {
            for (c, col) in cols.iter().enumerate() {
                let got = &cells[r * cols.len() + c];
                if row.has_key == 0 || col.has_key == 0 {
                    assert_eq!(got.text.len, 0);
                    continue;
                }
                let got = (read(got.text), got.align);
                let mut align = 9;
                let want = read(wheelhouse_table_cell(table, row.key, col.key, &mut align));
                assert_eq!(got, (want, align), "row {} col {}", row.key, col.key);
            }
        }
        for (axis, items, headers) in [(0, &rows, w.row_headers), (1, &cols, w.col_headers)] {
            let headers = slice::from_raw_parts(headers, items.len());
            for (item, got) in items.iter().zip(headers) {
                let want =
                    if item.has_key == 0 { String::new() } else { read(wheelhouse_table_header(table, axis, item.key, item.position)) };
                assert_eq!(read(*got), want);
            }
        }
        wheelhouse_table_free(table);
    }
}
