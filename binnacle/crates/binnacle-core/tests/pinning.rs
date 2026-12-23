//! Seam 1 scenarios for pinning: Keys pinned to an axis's leading edge are
//! drawn in their own Strip between the Header Band and the scrolling
//! Strip, which skips them.

use binnacle_core::{
    Action, Axis, AxisConfig, ChangeNotice, Edge, FocusStep, Grid, Key, Located, Modifiers,
    PointerEvent, SortColumn, SortSpec, ViewSpec, Viewport,
};
use binnacle_testkit::{ColumnMajorTable, IdentityTable, KeyedTable, Scenario};
use hegel::generators as gs;
use hegel::{Generator, TestCase};

/// 4 rows of 1 under a 1-high header band; 10 columns of 6 with a Gap of 1
/// after a 4-wide row header band. Column p starts at x `4 + 7p`.
fn table() -> Scenario<IdentityTable> {
    Scenario::identity(
        AxisConfig::new(4, 1.0).header(1.0),
        AxisConfig::new(10, 6.0).header(4.0).gap(1.0),
    )
}

const V: Viewport = Viewport {
    width: 32.0,
    height: 5.0,
};

#[test]
fn a_pinned_column_stays_at_the_left_while_the_body_scrolls() {
    let mut s = table();
    let mut out = s.step("start", V);
    s.input(|g| g.pin(Axis::Cols, Edge::Leading, Key(2)));
    out += &s.step("pin column 2: it leads, the body skips it", V);
    s.input(|g| g.action(Action::Scroll { dx: 10.0, dy: 0.0 }));
    out += &s.step("scroll right 10: only the body moves", V);
    s.input(|g| g.unpin(Axis::Cols, Key(2)));
    out += &s.step("unpin: back in its place, the anchor kept", V);
    s.input(|g| {
        g.pin(Axis::Cols, Edge::Leading, Key(2));
        g.action(Action::Scroll { dx: 100.0, dy: 0.0 });
    });
    out += &s.step(
        "pin again and go far right: the scroll extent leaves it out",
        V,
    );
    insta::assert_snapshot!(out);
}

#[test]
fn clicks_and_borders_land_on_the_pinned_and_the_scrolling_strips() {
    let mut s = table();
    s.input(|g| {
        g.set_border_grab(0.5);
        g.pin(Axis::Cols, Edge::Leading, Key(5));
    });
    s.frame(V);
    s.input(|g| g.action(Action::Scroll { dx: 10.0, dy: 0.0 }));
    let mut out = s.step("column 5 pinned, the body scrolled right 10", V);
    s.click(6.0, 2.5, Modifiers::NONE);
    out += &s.step("click the pinned column's cell: row 1, column 5", V);
    s.click(15.0, 3.5, Modifiers::NONE);
    out += &s.step("click the scrolling Strip: row 2, column 2", V);
    s.click(10.5, 2.5, Modifiers::NONE);
    out += &s.step("click the edge Gap: the pinned column's Gap, nothing", V);
    s.input(|g| g.pointer(PointerEvent::moved(10.5, 0.5)));
    out += &s.step("hover the pinned header's border: a resize cursor", V);
    s.input(|g| {
        g.pointer(PointerEvent::down(10.5, 0.5));
        g.pointer(PointerEvent::moved(12.5, 0.5));
    });
    out += &s.step(
        "drag it 2 right: the pinned column widens, the body follows",
        V,
    );
    s.input(|g| g.pointer(PointerEvent::up(12.5, 0.5)));
    out += &s.step("release: SizeChanged", V);
    insta::assert_snapshot!(out);
}

/// Six records as columns over three fields: field 0 holds
/// `[5, 13, 8, 31, 9, 23]` and sorts, field 1 the record's index times 10.
/// Fields of 1 under a 1-high header band, records of 4 with a Gap of 1
/// after a 4-wide row header band.
fn records() -> Scenario<ColumnMajorTable> {
    let field0 = [5, 13, 8, 31, 9, 23];
    let records = (0..6)
        .map(|i| vec![Some(field0[i]), Some(i as i64 * 10)])
        .collect();
    let grid = Grid::new(
        AxisConfig::new(2, 1.0).header(1.0),
        AxisConfig::new(6, 4.0).header(4.0).gap(1.0),
    );
    Scenario::new(grid, ColumnMajorTable::new(records, 2, [0]))
}

const NARROW: Viewport = Viewport {
    width: 24.0,
    height: 3.0,
};

#[test]
fn a_pin_follows_its_key_through_a_sort_and_sleeps_while_filtered_out() {
    let mut s = records();
    s.input(|g| g.pin(Axis::Cols, Edge::Leading, Key(4)));
    let mut out = s.step("record 4 pinned", NARROW);
    s.input(|g| {
        g.request_view(ViewSpec::default().with_sort(
            Axis::Cols,
            SortSpec::new(vec![SortColumn::descending(Key(0))]),
        ))
    });
    out += &s.step(
        "the records sorted by field 0, descending: record 4 (9) is Position 3 now, still pinned",
        NARROW,
    );
    let notice = s.source.filter(|r| r[0].is_some_and(|v| v > 10));
    s.input(|g| g.notify(Axis::Cols, notice));
    out += &s.step(
        "filter to field 0 over 10: record 4 has gone, its pin sleeps",
        NARROW,
    );
    let notice = s.source.filter(|_| true);
    s.input(|g| g.notify(Axis::Cols, notice));
    out += &s.step(
        "the filter cleared: record 4 is back in its pinned Strip",
        NARROW,
    );
    insta::assert_snapshot!(out);
}

/// What a step of [`every_shown_item_is_drawn_exactly_once`] does.
#[derive(Clone, Debug)]
enum Op {
    Pin(u64, Edge),
    Unpin(u64),
    Scroll(f32),
    /// Any sort: the items in a new order, given as a permutation.
    Sort(Vec<usize>),
    Remove(u64),
    Resize(u64, f32),
    Length(f32),
    EdgeGap(f32),
}

#[hegel::composite]
fn op(tc: &TestCase) -> Op {
    let key = || gs::integers::<u64>().max_value(30);
    let edge = || gs::sampled_from(vec![Edge::Leading, Edge::Trailing]);
    tc.draw(hegel::one_of!(
        hegel::tuples!(key(), edge()).map(|(k, e)| Op::Pin(k, e)),
        hegel::tuples!(key(), edge()).map(|(k, e)| Op::Pin(k, e)),
        key().map(Op::Unpin),
        gs::floats::<f32>()
            .min_value(-40.0)
            .max_value(40.0)
            .map(Op::Scroll),
        gs::permutations((0..30).collect::<Vec<usize>>()).map(Op::Sort),
        gs::integers::<u64>().max_value(30).map(Op::Remove),
        hegel::tuples!(key(), gs::floats::<f32>().min_value(1.0).max_value(12.0))
            .map(|(k, s)| Op::Resize(k, s)),
        gs::floats::<f32>()
            .min_value(4.0)
            .max_value(60.0)
            .map(Op::Length),
        gs::floats::<f32>().map(Op::EdgeGap),
    ))
}

/// Through pins on both edges, unpins, scrolls, sorts, removals, resizes
/// and Edge Gaps on either axis, each pinned Strip draws its pinned Keys in pin order at
/// their Positions (the trailing one ending at the viewport's end while
/// the pins fit), and the scrolling Strip draws every other item between
/// its ends once, in order.
#[hegel::test(test_cases = 500)]
fn every_shown_item_is_drawn_exactly_once(tc: TestCase) {
    let axis = tc.draw(gs::sampled_from(vec![Axis::Rows, Axis::Cols]));
    let count = tc.draw(gs::integers::<u64>().max_value(25));
    let gap = tc.draw(gs::sampled_from(vec![0.0f32, 1.0]));
    let size = tc.draw(gs::sampled_from(vec![1.0f32, 3.0, 6.0]));
    let header = tc.draw(gs::sampled_from(vec![0.0f32, 4.0]));
    let along = AxisConfig::new(count, size).header(header).gap(gap);
    let across = AxisConfig::new(3, 1.0).header(1.0);
    let (grid, table) = match axis {
        Axis::Rows => (Grid::new(along, across), KeyedTable::new(count, 3)),
        Axis::Cols => (Grid::new(across, along), KeyedTable::new(3, count)),
    };
    let mut s = Scenario::new(grid, table);
    let mut pins: [Vec<u64>; 2] = Default::default();
    let mut length = 30.0;
    for op in tc.draw(gs::vecs(op()).min_size(1).max_size(12)) {
        match op {
            Op::Pin(k, edge) => {
                pins.iter_mut().for_each(|p| p.retain(|&x| x != k));
                pins[edge.index()].push(k);
                s.input(|g| g.pin(axis, edge, Key(k)));
            }
            Op::Unpin(k) => {
                pins.iter_mut().for_each(|p| p.retain(|&x| x != k));
                s.input(|g| g.unpin(axis, Key(k)));
            }
            Op::Scroll(d) => s.input(|g| {
                let (dx, dy) = match axis {
                    Axis::Rows => (0.0, d),
                    Axis::Cols => (d, 0.0),
                };
                g.action(Action::Scroll { dx, dy })
            }),
            Op::Sort(order) => {
                let keys = &mut s.source.axes[axis.index()];
                let sorted: Vec<Key> = (order.iter())
                    .filter_map(|&i| keys.get(i).copied())
                    .collect();
                *keys = sorted;
                s.input(|g| g.notify(axis, binnacle_core::ChangeNotice::Reordered));
            }
            Op::Remove(at) => {
                let notice = s.source.remove(axis, at, 1);
                s.input(|g| g.notify(axis, notice));
            }
            Op::Resize(k, size) => s.input(|g| g.set_size(axis, Key(k), size)),
            Op::Length(l) => length = l,
            Op::EdgeGap(g) => s.input(|grid| grid.set_edge_gap(axis, g)),
        }
        // Answer every Locate a sort asked, as a host would by its frame.
        s.frame(Viewport::new(length, length));
        let keys = s.source.axes[axis.index()].clone();
        let snap = s.frame(Viewport::new(length, length));
        let position = |k: u64| keys.iter().position(|&x| x == Key(k)).map(|p| p as u64);
        let mut pinned_at = Vec::new();
        for edge in Edge::ALL {
            // Each pinned Strip draws each of its pinned Keys the table has,
            // in pin order, at its Position.
            let strip = snap.pinned(axis, edge);
            let drawn: Vec<(Option<Key>, u64)> =
                strip.iter().map(|i| (i.key, i.position)).collect();
            let expected: Vec<(Option<Key>, u64)> = (pins[edge.index()].iter())
                .filter_map(|&k| Some((Some(Key(k)), position(k)?)))
                .collect();
            assert_eq!(drawn, expected, "{edge:?} pinned Strip");
            pinned_at.extend(expected.iter().map(|&(_, p)| p));
            for pair in strip.windows(2) {
                // The trailing Strip is laid out back from the far end, so
                // its sums round the other way.
                let (at, want) = (pair[1].offset, pair[0].end() + gap);
                let slack = if edge == Edge::Trailing {
                    4.0 * f32::EPSILON * at.abs().max(1.0)
                } else {
                    0.0
                };
                assert!((at - want).abs() <= slack, "{edge:?} {strip:?}");
            }
            if edge == Edge::Trailing
                && let (Some(first), Some(last)) = (strip.first(), strip.last())
                && first.offset >= header
            {
                let slack = 4.0 * f32::EPSILON * length.max(1.0);
                assert!(
                    (last.end() - length).abs() <= slack,
                    "trailing Strip {strip:?}"
                );
            }
        }
        // The scrolling Strip draws the Positions between its ends that are
        // not pinned, each once, in order, side by side.
        let strip = snap.strip(axis);
        for item in strip {
            assert!(!pinned_at.contains(&item.position), "{item:?} is pinned");
            assert_eq!(item.key, Some(keys[item.position as usize]), "{item:?}");
        }
        for pair in strip.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(
                (a.position + 1..b.position).all(|p| pinned_at.contains(&p)),
                "{a:?} then {b:?} leaves out an item that is not pinned"
            );
            assert_eq!(b.offset, a.end() + gap, "{a:?} then {b:?}");
        }
        // It starts at the scrolling region and reaches its end, or the
        // last item that is not pinned.
        let region = snap.scrolling(axis);
        if let (Some(first), Some(last)) = (strip.first(), strip.last()) {
            assert!(first.offset <= region.start + gap && first.end() > region.start);
            let last_shown = (0..keys.len() as u64)
                .rev()
                .find(|p| !pinned_at.contains(p));
            assert!(
                last.end() + gap >= region.end || Some(last.position) == last_shown,
                "{last:?} stops short of {region:?}"
            );
        } else if region.end - region.start > gap {
            // A region no longer than the Gap may lie wholly in one.
            assert!(
                keys.len() == pinned_at.len(),
                "nothing scrolls in {region:?} though some items are not pinned"
            );
        }
    }
}

/// Columns 0 and 1 pinned leave a scrolling region one wide at 8..9; with
/// the body scrolled by 3, column 2 ends at 8 and column 3 starts at 9, so
/// the region shows only the Gap between them and no column is drawn there.
#[test]
fn a_scrolling_region_no_wider_than_the_gap_may_draw_no_item() {
    let mut s = Scenario::new(
        Grid::new(
            AxisConfig::new(3, 1.0).header(1.0),
            AxisConfig::new(9, 3.0).gap(1.0),
        ),
        KeyedTable::new(3, 9),
    );
    s.input(|g| {
        g.pin(Axis::Cols, Edge::Leading, Key(0));
        g.pin(Axis::Cols, Edge::Leading, Key(1));
    });
    s.frame(Viewport::new(9.0, 4.0));
    s.input(|g| g.action(Action::Scroll { dx: 3.0, dy: 0.0 }));
    let snap = s.frame(Viewport::new(9.0, 4.0));
    assert_eq!(snap.pinned(Axis::Cols, Edge::Leading).len(), 2);
    assert_eq!(snap.scrolling(Axis::Cols), 8.0..9.0);
    assert!(snap.cols().is_empty(), "{:?}", snap.cols());
}

/// 12 rows of 1 under a 1-high header band, columns as in [`table`].
fn tall() -> Scenario<IdentityTable> {
    Scenario::identity(
        AxisConfig::new(12, 1.0).header(1.0),
        AxisConfig::new(10, 6.0).header(4.0).gap(1.0),
    )
}

const SHORT: Viewport = Viewport {
    width: 40.0,
    height: 7.0,
};

#[test]
fn trailing_pins_sit_flush_with_the_far_edge_in_pin_order() {
    let mut s = tall();
    let mut out = s.step("start", SHORT);
    s.input(|g| {
        g.pin(Axis::Cols, Edge::Trailing, Key(1));
        g.pin(Axis::Cols, Edge::Trailing, Key(7));
    });
    out += &s.step(
        "pin columns 1 then 7 right: drawn in that order, 7 ending at the edge",
        SHORT,
    );
    s.input(|g| {
        g.pin(Axis::Rows, Edge::Leading, Key(5));
        g.pin(Axis::Rows, Edge::Trailing, Key(0));
    });
    out += &s.step("pin row 5 to the top and row 0 to the bottom", SHORT);
    s.input(|g| {
        g.action(Action::Scroll {
            dx: 100.0,
            dy: 100.0,
        })
    });
    out += &s.step(
        "scroll to the far corner: the last scrolling items end where the trailing Strips begin",
        SHORT,
    );
    s.input(|g| g.pin(Axis::Cols, Edge::Leading, Key(1)));
    out += &s.step("pin column 1 left: it leaves the trailing Strip", SHORT);
    insta::assert_snapshot!(out);
}

#[test]
fn a_trailing_pinned_column_is_clicked_and_resized_from_its_leading_border() {
    let mut s = tall();
    s.input(|g| {
        g.set_border_grab(0.5);
        g.pin(Axis::Cols, Edge::Trailing, Key(7));
    });
    let mut out = s.step("column 7 pinned right, from 34 to the edge at 40", SHORT);
    s.click(36.0, 2.5, Modifiers::NONE);
    out += &s.step("click its cell: row 1, column 7", SHORT);
    s.click(33.5, 2.5, Modifiers::NONE);
    out += &s.step("click the edge Gap before it: nothing", SHORT);
    s.input(|g| g.pointer(PointerEvent::moved(33.5, 0.5)));
    out += &s.step("hover the Gap before its header: a resize cursor", SHORT);
    s.input(|g| {
        g.pointer(PointerEvent::down(33.5, 0.5));
        g.pointer(PointerEvent::moved(31.5, 0.5));
    });
    out += &s.step(
        "drag it 2 left: column 7 widens to 8 from the edge, the guide at its start",
        SHORT,
    );
    s.input(|g| g.pointer(PointerEvent::up(31.5, 0.5)));
    out += &s.step("release: SizeChanged", SHORT);
    insta::assert_snapshot!(out);
}

/// A Grid over a [`KeyedTable`] of `count` items along `axis` (sizes 3 with a
/// Gap of 1 across, 1 down) and 4 along the other, both under header bands,
/// with `leading` and `trailing` pinned to `axis`'s edges, in that order.
fn pinned_keyed(axis: Axis, count: u64, leading: &[u64], trailing: &[u64]) -> Scenario<KeyedTable> {
    let (rows, cols) = match axis {
        Axis::Rows => (
            AxisConfig::new(count, 1.0),
            AxisConfig::new(4, 3.0).gap(1.0),
        ),
        Axis::Cols => (
            AxisConfig::new(4, 1.0),
            AxisConfig::new(count, 3.0).gap(1.0),
        ),
    };
    let grid = Grid::new(rows.header(1.0), cols.header(4.0));
    let (r, c) = match axis {
        Axis::Rows => (count, 4),
        Axis::Cols => (4, count),
    };
    let mut s = Scenario::new(grid, KeyedTable::new(r, c));
    s.input(|g| {
        for &k in leading {
            g.pin(axis, Edge::Leading, Key(k));
        }
        for &k in trailing {
            g.pin(axis, Edge::Trailing, Key(k));
        }
    });
    s
}

/// The Keys of `axis` in drawn order, from the model: the leading pins, the
/// rest in the table's order, then the trailing pins.
fn drawn_order(keys: &[Key], leading: &[u64], trailing: &[u64]) -> Vec<Key> {
    let pinned = |k: &Key| leading.contains(&k.0) || trailing.contains(&k.0);
    (leading.iter().map(|&k| Key(k)))
        .chain(keys.iter().copied().filter(|k| !pinned(k)))
        .chain(trailing.iter().map(|&k| Key(k)))
        .collect()
}

/// Up to `n` distinct Keys below `count`, none of them in `taken`.
fn some_keys(tc: &TestCase, count: u64, n: usize, taken: &[u64]) -> Vec<u64> {
    let keys = tc.draw(
        gs::vecs(gs::integers::<u64>().max_value(count - 1))
            .max_size(n)
            .unique(true),
    );
    keys.into_iter().filter(|k| !taken.contains(k)).collect()
}

/// From the first drawn item, arrow keys step through every drawn item in
/// drawn order, on either axis, each shown as it is focused, and back
/// again.
#[hegel::test(test_cases = 300)]
fn arrow_keys_visit_every_drawn_item_in_drawn_order(tc: TestCase) {
    let axis = tc.draw(gs::sampled_from(vec![Axis::Rows, Axis::Cols]));
    let count = tc.draw(gs::integers::<u64>().min_value(1).max_value(20));
    let leading = some_keys(&tc, count, 3, &[]);
    let trailing = some_keys(&tc, count, 3, &leading);
    let mut s = pinned_keyed(axis, count, &leading, &trailing);
    let viewport = Viewport::new(40.0, 10.0);
    s.frame(viewport);
    let expected = drawn_order(&s.source.axes[axis.index()], &leading, &trailing);
    let step = |forward| Action::MoveFocus {
        axis,
        by: FocusStep::Item,
        forward,
        extend: false,
    };
    let check = |s: &mut Scenario<KeyedTable>, i: usize| {
        let snap = s.frame(viewport);
        let focus = snap.focus(axis).expect("focus placed");
        assert_eq!(focus.key, Some(expected[i]), "item {i} of {expected:?}");
        assert!(snap.focus_rect().is_some(), "item {i} focused out of view");
    };
    s.input(|g| {
        g.action(Action::MoveFocus {
            axis,
            by: FocusStep::Edge,
            forward: false,
            extend: false,
        })
    });
    check(&mut s, 0);
    for i in 1..expected.len() {
        s.input(|g| g.action(step(true)));
        check(&mut s, i);
    }
    s.input(|g| g.action(step(true)));
    check(&mut s, expected.len() - 1);
    for i in (0..expected.len() - 1).rev() {
        s.input(|g| g.action(step(false)));
        check(&mut s, i);
    }
}

/// Extending the range with arrow keys from any drawn item covers exactly
/// the items drawn between its corners, by the model's drawn order, on
/// either axis: no item drawn between them is left out, and none outside
/// them is in.
#[hegel::test(test_cases = 300)]
fn the_range_covers_what_is_drawn_between_its_corners(tc: TestCase) {
    let axis = tc.draw(gs::sampled_from(vec![Axis::Rows, Axis::Cols]));
    let count = tc.draw(gs::integers::<u64>().min_value(1).max_value(20));
    let leading = some_keys(&tc, count, 3, &[]);
    let trailing = some_keys(&tc, count, 3, &leading);
    let mut s = pinned_keyed(axis, count, &leading, &trailing);
    let viewport = Viewport::new(40.0, 10.0);
    s.frame(viewport);
    let keys = s.source.axes[axis.index()].clone();
    let expected = drawn_order(&keys, &leading, &trailing);
    let last = expected.len() - 1;
    let start = tc.draw(gs::integers::<usize>().max_value(last));
    let steps = tc.draw(
        gs::integers::<i64>()
            .min_value(-(last as i64))
            .max_value(last as i64),
    );
    let (forward, by) = (steps > 0, steps.unsigned_abs());
    let step = |forward, extend| Action::MoveFocus {
        axis,
        by: FocusStep::Item,
        forward,
        extend,
    };
    s.input(|g| {
        g.action(Action::MoveFocus {
            axis,
            by: FocusStep::Edge,
            forward: false,
            extend: false,
        });
        for _ in 0..start {
            g.action(step(true, false));
        }
        for _ in 0..by {
            g.action(step(forward, true));
        }
    });
    let head = (start as i64 + steps).clamp(0, last as i64) as usize;
    let snap = s.frame(viewport);
    assert_eq!(snap.focus(axis).and_then(|f| f.key), Some(expected[head]));
    let (lo, hi) = (start.min(head), start.max(head));
    let position = |k: Key| keys.iter().position(|&x| x == k).unwrap() as u64;
    match snap.selection_range() {
        None => assert_eq!(lo, hi, "no range from {start} to {head}"),
        Some(range) => {
            for (i, &k) in expected.iter().enumerate() {
                assert_eq!(
                    range.covers(axis, position(k)),
                    (lo..=hi).contains(&i),
                    "item {i} ({k:?}) of {expected:?}, range {range:?}"
                );
            }
        }
    }
}

#[test]
fn freeze_up_to_here_pins_from_the_start_and_is_capped_at_what_fits() {
    let mut s = tall();
    s.frame(SHORT);
    s.input(|g| g.pin(Axis::Cols, Edge::Trailing, Key(9)));
    let mut out = s.step("column 9 pinned right: 4 to 32 scrolls", SHORT);
    s.input(|g| g.freeze(Axis::Cols, Key(2)));
    out += &s.step("freeze up to column 2: columns 0 to 2 pinned left", SHORT);
    s.input(|g| g.freeze(Axis::Cols, Key(0)));
    out += &s.step(
        "freeze up to column 0, a pin: the pins after it are unpinned",
        SHORT,
    );
    s.input(|g| g.freeze(Axis::Cols, Key(9)));
    out += &s.step("freeze up to column 9, pinned right: nothing", SHORT);
    s.input(|g| g.freeze(Axis::Cols, Key(7)));
    out += &s.step(
        "freeze up to column 7: only 1 and 2 fit beside columns 0 and 9, leaving room to scroll",
        SHORT,
    );
    s.input(|g| g.freeze(Axis::Rows, Key(3)));
    out += &s.step("freeze up to row 3", SHORT);
    insta::assert_snapshot!(out);
}

#[test]
fn freeze_far_from_the_start_waits_for_the_keys_from_the_start() {
    let mut s = Scenario::identity(
        AxisConfig::new(4, 1.0).header(1.0),
        AxisConfig::new(100, 6.0).header(4.0).gap(1.0),
    );
    s.frame(V);
    s.input(|g| g.scroll_to_item(Axis::Cols, 50));
    let mut out = s.step("scrolled to column 50", V);
    s.input(|g| g.freeze(Axis::Cols, Key(51)));
    out += &s.step(
        "freeze up to column 51: columns 0 to 2 fit, fetched with a Window from the start",
        V,
    );
    insta::assert_snapshot!(out);
}

/// "Freeze up to here" on a drawn item pins, after the leading pins, every
/// item not pinned already from the start of the axis to it, in the
/// table's order, but no more than fit before the trailing Strip with room
/// left for an item to scroll; on a leading pin it unpins the pins after
/// it, on a trailing pin it does nothing. Wherever the axis was scrolled.
#[hegel::test(test_cases = 300)]
fn freeze_up_to_here_pins_from_the_start_as_far_as_fits(tc: TestCase) {
    let axis = tc.draw(gs::sampled_from(vec![Axis::Rows, Axis::Cols]));
    let count = tc.draw(gs::integers::<u64>().min_value(1).max_value(60));
    let leading = some_keys(&tc, count, 2, &[]);
    let trailing = some_keys(&tc, count, 2, &leading);
    let mut s = pinned_keyed(axis, count, &leading, &trailing);
    let viewport = Viewport::new(40.0, 10.0);
    s.frame(viewport);
    let scroll = tc.draw(gs::integers::<u64>().max_value(count - 1));
    s.input(|g| g.scroll_to_item(axis, scroll));
    let snap = s.frame(viewport);
    let drawn: Vec<Key> = snap.drawn(axis).filter_map(|i| i.key).collect();
    let key = tc.draw(gs::sampled_from(drawn));
    s.input(|g| g.freeze(axis, key));
    s.frame(viewport);
    let keys = s.source.axes[axis.index()].clone();
    let snap = s.frame(viewport);
    // The model's geometry: items of `size` with a Gap of 1 across, 0 down.
    let (size, gap, header, extent) = match axis {
        Axis::Rows => (1.0f32, 0.0f32, 1.0f32, 10.0f32),
        Axis::Cols => (3.0, 1.0, 4.0, 40.0),
    };
    let expected: Vec<u64> = if let Some(i) = leading.iter().position(|&k| k == key.0) {
        leading[..=i].to_vec()
    } else if trailing.contains(&key.0) {
        leading.clone()
    } else {
        let stride = size + gap;
        let mut offset = header + stride * leading.len() as f32;
        let end = extent - stride * trailing.len() as f32;
        let mut frozen = leading.clone();
        for k in keys.iter().take_while(|&&k| k != key).chain([&key]) {
            if leading.contains(&k.0) || trailing.contains(&k.0) {
                continue;
            }
            if offset + stride + size > end {
                break;
            }
            offset += stride;
            frozen.push(k.0);
        }
        frozen
    };
    let pinned = |edge| -> Vec<u64> {
        (snap.pinned(axis, edge).iter())
            .filter_map(|i| i.key.map(|k| k.0))
            .collect()
    };
    assert_eq!(pinned(Edge::Leading), expected, "freeze up to {key:?}");
    assert_eq!(pinned(Edge::Trailing), trailing);
}

/// An Edge Gap wider than the axis's Gap spaces the pinned Strips from the
/// scrolling one only, as ratatui gives rows with no Gap a line for the
/// edge's `═` rule. Freeze leaves it room too.
#[test]
fn an_edge_gap_spaces_the_pinned_strips_from_the_scrolling_one() {
    let mut s = tall();
    let mut out = s.step("start", SHORT);
    s.input(|g| {
        g.set_edge_gap(Axis::Rows, 1.0);
        g.pin(Axis::Rows, Edge::Leading, Key(5));
        g.pin(Axis::Rows, Edge::Leading, Key(7));
        g.pin(Axis::Rows, Edge::Trailing, Key(0));
    });
    out += &s.step(
        "an Edge Gap of 1 on the rows, which have none, and rows 5 and 7 pinned top and 0 bottom: a line after the top Strip and before the bottom one, none between 5 and 7",
        SHORT,
    );
    s.input(|g| g.set_edge_gap(Axis::Cols, 0.5));
    out += &s.step(
        "an Edge Gap smaller than the columns' Gap changes nothing",
        SHORT,
    );
    s.input(|g| {
        g.unpin(Axis::Rows, Key(5));
        g.unpin(Axis::Rows, Key(7));
        g.unpin(Axis::Rows, Key(0));
        g.freeze(Axis::Rows, Key(5));
    });
    out += &s.step(
        "freeze up to row 5: rows 0 to 3 fit, leaving the Edge Gap and a row to scroll",
        SHORT,
    );
    insta::assert_snapshot!(out);
}

/// An Edge Gap that is negative or not finite is ignored: the layout stays
/// as the last one set left it.
#[hegel::test(test_cases = 200)]
fn an_edge_gap_that_is_negative_or_not_finite_changes_nothing(tc: TestCase) {
    let axis = tc.draw(gs::sampled_from(vec![Axis::Rows, Axis::Cols]));
    let mut s = tall();
    s.input(|g| {
        g.pin(axis, Edge::Leading, Key(5));
        g.pin(axis, Edge::Trailing, Key(0));
        g.set_edge_gap(
            axis,
            tc.draw(gs::floats::<f32>().min_value(0.0).max_value(8.0)),
        );
    });
    let before = s.frame(SHORT).scrolling(axis);
    let bad = tc.draw(hegel::one_of!(
        gs::floats::<f32>().max_value(-f32::MIN_POSITIVE),
        gs::sampled_from(vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY]),
    ));
    s.input(|g| g.set_edge_gap(axis, bad));
    assert_eq!(s.frame(SHORT).scrolling(axis), before);
}

/// With 8 kept to scroll, the pinned Strips of [`table`]'s columns share 20
/// of the 32: the leading one keeps its share first, the trailing one clips
/// first, each at its inside end, and nothing unpins.
#[test]
fn too_wide_pinned_strips_clip_trailing_first_and_never_unpin() {
    let mut s = table();
    s.input(|g| {
        g.set_min_scrolling(Axis::Cols, 8.0);
        g.pin(Axis::Cols, Edge::Leading, Key(2));
        g.pin(Axis::Cols, Edge::Leading, Key(3));
        g.pin(Axis::Cols, Edge::Trailing, Key(9));
    });
    let mut out = s.step(
        "columns 2 and 3 pinned left, 9 right: 9 clips at its inside end",
        V,
    );
    s.input(|g| g.pin(Axis::Cols, Edge::Leading, Key(5)));
    out += &s.step(
        "pin column 5 left too: it clips at the inside end, and 9 has no room",
        V,
    );
    s.click(13.0, 2.5, Modifiers::NONE);
    s.click(25.0, 3.5, Modifiers::SHIFT);
    out += &s.step(
        "select from column 3 to column 0: the leading fill stops where 5 clips",
        V,
    );
    s.input(|g| g.set_min_scrolling(Axis::Cols, 0.0));
    out += &s.step("keep nothing to scroll: the pins take the whole width", V);
    s.input(|g| g.unpin(Axis::Cols, Key(3)));
    out += &s.step("unpin column 3: 9 comes back whole", V);
    insta::assert_snapshot!(out);
}

/// As in [`too_wide_pinned_strips_clip_trailing_first_and_never_unpin`]:
/// focus on a clipped pinned item slides its Strip to show it, and the
/// trailing Strip, clipped whole, makes room for its focused item.
#[test]
fn focusing_a_clipped_pinned_item_slides_its_strip_to_show_it() {
    let mut s = table();
    s.input(|g| {
        g.set_min_scrolling(Axis::Cols, 8.0);
        for key in [2, 3, 5] {
            g.pin(Axis::Cols, Edge::Leading, Key(key));
        }
        g.pin(Axis::Cols, Edge::Trailing, Key(9));
        g.set_focus(Key(1), Key(3));
    });
    let mut out = s.step(
        "columns 2, 3, 5 pinned left, 9 right, column 5 clipped: focus column 3",
        V,
    );
    s.input(|g| g.set_focus(Key(1), Key(5)));
    out += &s.step(
        "focus column 5: the leading Strip slides, under the Header Band",
        V,
    );
    s.click(18.0, 2.5, Modifiers::NONE);
    out += &s.step("click column 5's cell where it slid to: it stays", V);
    s.input(|g| {
        g.action(Action::MoveFocus {
            axis: Axis::Cols,
            by: FocusStep::Edge,
            forward: true,
            extend: false,
        })
    });
    out += &s.step(
        "End: focus on column 9, clipped whole: the trailing Strip takes room from the leading one",
        V,
    );
    s.input(|g| {
        g.action(Action::MoveFocus {
            axis: Axis::Cols,
            by: FocusStep::Edge,
            forward: false,
            extend: false,
        })
    });
    out += &s.step("Home: focus on column 2, and the Strips clip as before", V);
    insta::assert_snapshot!(out);
}

/// Columns 30 and 35 of 40 pinned left, then the table refiltered to the
/// Keys from 10 on without 35: both pins wait for `Locate`, drawn as they
/// were, then 30 is found at 20 and 35 goes dormant. Refiltered back with
/// 35, it returns after 30, in pin order.
#[test]
fn a_pin_waiting_for_locate_is_drawn_as_before_and_one_gone_returns_in_place() {
    let mut s = pinned_keyed(Axis::Cols, 40, &[30, 35], &[]);
    let v = Viewport::new(30.0, 4.0);
    let mut out = s.step("columns 30 and 35 pinned left", v);
    let refilter = |s: &mut Scenario<KeyedTable>, keep: &dyn Fn(u64) -> bool| {
        let keys: Vec<Key> = (0..40).filter(|&k| keep(k)).map(Key).collect();
        let count = keys.len() as u64;
        s.source.axes[Axis::Cols.index()] = keys;
        s.input(|g| g.notify(Axis::Cols, ChangeNotice::Refiltered(count)));
    };
    refilter(&mut s, &|k| k >= 10 && k != 35);
    out += &s.step_waiting(
        "refiltered to 10 on without 35, Locates unanswered: both pins drawn as before",
        v,
    );
    out += &s.step("the answers: 30 found at 20, 35 gone and dormant", v);
    refilter(&mut s, &|k| k >= 10);
    out += &s.step_waiting(
        "refiltered with 35 back: the dormant pin is asked about again",
        v,
    );
    out += &s.step("found: 35 returns after 30, in pin order", v);
    insta::assert_snapshot!(out);
}

/// Whatever is pinned, sized, spaced, kept to scroll or focused, every pin stays in
/// its Strip in pin order, and each pinned Strip draws inside its region at
/// its own end of the axis. Unless focus is on a pin, the Strips with their
/// Edge Gaps leave the minimum scrolling region (or are clipped whole), and
/// the trailing one clips before the leading one does. A focused pin is
/// shown as far as its region allows.
#[hegel::test(test_cases = 500)]
fn pinned_strips_clip_trailing_first_and_show_a_focused_pin(tc: TestCase) {
    let axis = tc.draw(gs::sampled_from(vec![Axis::Rows, Axis::Cols]));
    let count = tc.draw(gs::integers::<u64>().min_value(1).max_value(12));
    let len = |lo: f32, hi: f32| tc.draw(gs::floats::<f32>().min_value(lo).max_value(hi));
    let gap = len(0.0, 2.0);
    let header = len(0.0, 6.0);
    let edge_gap = len(0.0, 3.0);
    let mut s = pinned_keyed(axis, count, &[], &[]);
    let length = len(header, 80.0);
    let min = len(0.0, 40.0);
    s.input(|g| {
        g.set_gap(axis, gap);
        g.set_header(axis, header);
        g.set_min_scrolling(axis, min);
        g.set_edge_gap(axis, edge_gap);
    });
    let mut pins: [Vec<u64>; 2] = Default::default();
    for key in some_keys(&tc, count, 8, &[]) {
        let edge = tc.draw(gs::sampled_from(vec![Edge::Leading, Edge::Trailing]));
        let size = len(0.5, 20.0);
        pins[edge.index()].push(key);
        s.input(|g| {
            g.pin(axis, edge, Key(key));
            g.set_size(axis, Key(key), size);
        });
    }
    let all: Vec<u64> = pins.concat();
    let focus = if all.is_empty() {
        None
    } else {
        tc.draw(gs::optional(gs::sampled_from(all.clone())))
    };
    if let Some(key) = focus {
        s.input(|g| match axis {
            Axis::Rows => g.set_focus(Key(key), Key(0)),
            Axis::Cols => g.set_focus(Key(0), Key(key)),
        });
    }
    let viewport = match axis {
        Axis::Rows => Viewport::new(30.0, length),
        Axis::Cols => Viewport::new(length, 30.0),
    };
    s.frame(viewport);
    let snap = s.frame(viewport);
    let edge_gap = gap.max(edge_gap);
    // Regions are sums of sizes and Gaps, so they round.
    let eps = 1e-4 * length.max(1.0);
    let mut used = 0.0;
    let mut clipped = [false; 2];
    for edge in Edge::ALL {
        let strip = snap.pinned(axis, edge);
        let keys: Vec<u64> = strip.iter().filter_map(|i| i.key).map(|k| k.0).collect();
        assert_eq!(keys, pins[edge.index()], "{edge:?} pins in pin order");
        let region = snap.pinned_region(axis, edge);
        match edge {
            Edge::Leading => assert_eq!(region.start, header),
            Edge::Trailing => assert_eq!(region.end, length),
        }
        assert!(region.start <= region.end, "{edge:?} {region:?}");
        if let (Some(first), Some(last)) = (strip.first(), strip.last()) {
            let want = last.end() - first.offset;
            let len = region.end - region.start;
            assert!(
                len <= want + eps,
                "{edge:?} region {region:?} over {strip:?}"
            );
            clipped[edge.index()] = len < want - eps;
            used += len + edge_gap;
        }
    }
    let focused = focus.and_then(|k| {
        Edge::ALL.into_iter().find_map(|edge| {
            let item = snap
                .pinned(axis, edge)
                .iter()
                .find(|i| i.key == Some(Key(k)))?;
            Some((edge, *item))
        })
    });
    match focused {
        None => {
            let room = (length - header - min).max(0.0);
            let whole = (Edge::ALL.iter()).all(|&e| {
                snap.pinned_region(axis, e).is_empty() || snap.pinned(axis, e).is_empty()
            });
            assert!(used <= room + eps || whole, "pins take {used} of {room}");
            if clipped[Edge::Leading.index()] {
                assert!(
                    snap.pinned_region(axis, Edge::Trailing).is_empty(),
                    "the leading Strip clips while the trailing one shows"
                );
            }
        }
        Some((edge, item)) => {
            let region = snap.pinned_region(axis, edge);
            let shown = item.end().min(region.end) - item.offset.max(region.start);
            let len = region.end - region.start;
            assert!(
                shown >= item.size.min(len) - eps,
                "focused {item:?} shows {shown} of {region:?}"
            );
            // Its region holds it, as far as the room less the Edge Gaps
            // allows.
            let room = length - header - min;
            let gaps = (Edge::ALL.iter())
                .filter(|&&e| !snap.pinned(axis, e).is_empty())
                .count() as f32
                * edge_gap;
            assert!(
                len >= item.size.min(room - gaps) - eps,
                "focused {item:?} has only {region:?}"
            );
        }
    }
}

#[test]
fn a_frame_with_pins_still_waiting_for_locate_leaves_the_anchor_where_it_is() {
    // Five rows of 1 under a 1-high header band, in a viewport 3 high: four
    // pinned leave no room to scroll, and the leading Strip clips.
    let grid = Grid::new(
        AxisConfig::new(5, 1.0).header(1.0),
        AxisConfig::new(1, 3.0).header(2.0),
    );
    let mut s = Scenario::new(grid, KeyedTable::new(5, 1));
    let v = Viewport::new(4.0, 3.0);
    let mut out = String::new();
    let order = |s: &mut Scenario<KeyedTable>, keys: [u64; 5]| {
        s.source.axes[0] = keys.map(Key).to_vec();
        s.input(|g| g.notify(Axis::Rows, ChangeNotice::Reordered));
    };
    s.input(|g| {
        for k in [3, 0, 1] {
            g.pin(Axis::Rows, Edge::Leading, Key(k));
        }
    });
    out += &s.step_waiting("pin rows 3, 0 and 1, their Locates unanswered", v);
    order(&mut s, [0, 1, 2, 4, 3]);
    s.input(|g| g.pin(Axis::Rows, Edge::Leading, Key(2)));
    out += &s.step_waiting("swap rows 3 and 4 and pin row 2, still unanswered", v);
    for keys in [[0, 1, 4, 2, 3], [0, 4, 1, 2, 3], [4, 0, 1, 2, 3]] {
        order(&mut s, keys);
        out += &s.step_waiting(&format!("reorder to {keys:?}"), v);
    }
    let anchor = s.grid.snapshot().scroll_anchor(Axis::Rows);
    out += &s.step_waiting("another frame, nothing new: the anchor stays", v);
    assert_eq!(s.grid.snapshot().scroll_anchor(Axis::Rows), anchor);
    insta::assert_snapshot!(out);
}

#[test]
fn a_clipped_leading_strip_leaves_the_trailing_one_empty_however_sums_round() {
    // Rows 7 and 1 pinned to either edge with Edge Gaps of about 2, in a
    // viewport whose length leaves the leading Strip a hair short: the room
    // left over is a rounding error, not room for the trailing Strip.
    let mut s = pinned_keyed(Axis::Rows, 2, &[0], &[1]);
    s.input(|g| {
        g.set_header(Axis::Rows, 0.0);
        g.set_edge_gap(Axis::Rows, 2.000_000_5);
        g.set_size(Axis::Rows, Key(0), 7.0);
        g.set_size(Axis::Rows, Key(1), 1.0);
    });
    let v = Viewport::new(30.0, 10.973_386);
    s.frame(v);
    let snap = s.frame(v);
    assert!(snap.pinned_region(Axis::Rows, Edge::Leading).end < 7.0);
    let trailing = snap.pinned_region(Axis::Rows, Edge::Trailing);
    assert!(trailing.is_empty(), "{trailing:?}");
}

#[test]
fn focus_moves_made_while_a_pin_waits_for_locate_land_as_they_would_after() {
    let mut s = pinned_keyed(Axis::Rows, 3, &[2], &[]);
    let v = Viewport::new(20.0, 6.0);
    let mut out = s.step("row 2 pinned to the top, nothing focused", v);
    let up = Action::MoveFocus {
        axis: Axis::Rows,
        by: FocusStep::Item,
        forward: false,
        extend: false,
    };
    s.input(|g| {
        g.notify(Axis::Rows, ChangeNotice::Reordered);
        g.action(up.clone());
        g.action(up);
    });
    out += &s.step(
        "a sort that changes nothing, then Up twice before Locate answers: the moves wait; the first focuses row 0 at the top of the scrolling Strip, the second the pinned row 2 above it",
        v,
    );
    let focus = s.grid.snapshot().focus(Axis::Rows).and_then(|f| f.key);
    assert_eq!(focus, Some(Key(2)), "{out}");
    insta::assert_snapshot!(out);
}

#[test]
fn focusing_a_pinned_row_the_window_has_scrolled_past_leaves_the_anchor() {
    // Eleven rows of 1 under a 1-high header band, row 0 pinned, its
    // Locate never answered: once the Window has moved past row 0 the Grid
    // no longer trusts its Position, but it is still drawn pinned, so
    // focusing it scrolls nothing (#173).
    let grid = Grid::new(
        AxisConfig::new(11, 1.0).header(1.0),
        AxisConfig::new(1, 3.0).header(2.0),
    );
    let mut s = Scenario::new(grid, KeyedTable::new(11, 1));
    let v = Viewport::new(5.0, 3.0);
    s.input(|g| g.pin(Axis::Rows, Edge::Leading, Key(0)));
    let mut out = s.step_waiting("pin row 0, its Locate unanswered", v);
    s.input(|g| {
        g.set_focus(Key(3), Key(0));
        g.set_focus(Key(0), Key(0));
    });
    out += &s.step_waiting("focus row 3, then the pinned row 0", v);
    let anchor = s.grid.snapshot().scroll_anchor(Axis::Rows);
    assert_eq!(anchor.position, 3, "{out}");
    out += &s.step_waiting("another frame: the anchor stays on row 3", v);
    assert_eq!(s.grid.snapshot().scroll_anchor(Axis::Rows), anchor, "{out}");
    s.input(|g| g.set_gap(Axis::Rows, 0.0));
    out += &s.step_waiting("set the Gap it already has: nothing moves", v);
    assert_eq!(s.grid.snapshot().scroll_anchor(Axis::Rows), anchor, "{out}");
}

/// The host redraws an item on screen whose content changed, even one the
/// Grid no longer pins and whose Window a `Reordered` emptied: only the last
/// Snapshot still says it is drawn (#5313).
#[test]
fn a_content_change_to_a_drawn_pin_just_unpinned_is_reported() {
    let mut g = Grid::new(AxisConfig::new(14, 1.0), AxisConfig::new(0, 3.0));
    let _ = g.begin_frame(V);
    g.set_window(Axis::Rows, 0, &(0..14).map(Key).collect::<Vec<_>>());
    g.pin(Axis::Rows, Edge::Leading, Key(0));
    g.notify(Axis::Rows, ChangeNotice::Reordered);
    let drawn = g.snapshot().pinned(Axis::Rows, Edge::Leading)[0];
    assert_eq!((drawn.position, drawn.key), (0, Some(Key(0))));
    g.unpin(Axis::Rows, Key(0));
    g.notify(Axis::Rows, ChangeNotice::ContentChanged(0..1));
    assert!(g.snapshot().damage().positions);
}

/// Unpinning a Key that is not pinned changes nothing, so a Snapshot after
/// it draws what the last one did, even while a pin the Window has scrolled
/// past, pinned again to the other edge, waits for `Locate` (#5313).
#[test]
fn a_pin_pinned_again_out_of_the_window_lays_out_at_once() {
    let mut g = Grid::new(AxisConfig::new(14, 1.0), AxisConfig::new(0, 3.0));
    g.pin(Axis::Rows, Edge::Leading, Key(0));
    g.located(Axis::Rows, Key(0), Located::Found(0));
    g.action(Action::Scroll { dx: 0.0, dy: 100.0 });
    for (axis, range) in g.begin_frame(V) {
        assert!(range.start > 0, "row 0 is out of the Window");
        let keys: Vec<Key> = range.clone().map(Key).collect();
        g.set_window(axis, range.start, &keys);
    }
    g.pin(Axis::Rows, Edge::Trailing, Key(0));
    let thumb = g.snapshot().thumb(Axis::Rows);
    g.unpin(Axis::Rows, Key(99));
    let after = g.snapshot();
    assert!(!after.damage().any());
    assert_eq!(after.thumb(Axis::Rows), thumb);
}

/// A Window that holds a pinned Key says where it is as well as `located`
/// does, so once the Window moves past it the scrolling Strip still skips it
/// and the late answer changes nothing drawn (#5313).
#[test]
fn a_pin_the_window_has_shown_stays_placed_though_its_answer_is_due() {
    let mut g = Grid::new(AxisConfig::new(14, 1.0), AxisConfig::new(0, 3.0));
    let frame = |g: &mut Grid| {
        for (axis, range) in g.begin_frame(V) {
            let keys: Vec<Key> = range.clone().map(Key).collect();
            g.set_window(axis, range.start, &keys);
        }
        let snap = g.snapshot();
        (snap.thumb(Axis::Rows), snap.strip(Axis::Rows).to_vec())
    };
    g.pin(Axis::Rows, Edge::Leading, Key(0));
    frame(&mut g);
    g.action(Action::Scroll { dx: 0.0, dy: 100.0 });
    let drawn = frame(&mut g);
    g.located(Axis::Rows, Key(0), Located::Found(0));
    assert_eq!(frame(&mut g), drawn);
}
