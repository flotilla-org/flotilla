//! The Axis on its own, through its public API: built, sized, scrolled,
//! windowed and pinned with no Grid, as a chart's band axis is.

use binnacle_core::{AxisConfig, AxisState, Edge, Key, Position, ScrollAnchor};
use hegel::TestCase;
use hegel::generators as gs;

/// 1,000 items of 10 after a Header Band of 10, in a viewport of 100: nine
/// items show.
fn band() -> AxisState {
    let mut axis = AxisState::new(AxisConfig::new(1_000, 10.0).header(10.0));
    axis.set_extent(100.0);
    axis
}

/// Fills whatever Window the axis asks for with `Key(position)`.
fn fill(axis: &mut AxisState) {
    if let Some(range) = axis.window_request() {
        let keys: Vec<Key> = range.clone().map(Key).collect();
        axis.set_window(range.start, &keys);
    }
}

/// One frame: bounds, Window, layout.
fn frame(axis: &mut AxisState) {
    axis.clamp_anchor();
    fill(axis);
    axis.layout();
}

/// Each drawn item as (Position, offset, size).
fn drawn(axis: &AxisState) -> Vec<(Position, f32, f32)> {
    (axis.drawn())
        .map(|it| {
            assert_eq!(it.key, Some(Key(it.position)));
            (it.position, it.offset, it.size)
        })
        .collect()
}

#[test]
fn a_fresh_axis_asks_for_its_visible_items_and_overscan() {
    let mut axis = band();
    assert_eq!(axis.window_request(), Some(0..11));
    fill(&mut axis);
    assert_eq!(axis.window_request(), None);
}

#[test]
fn scrolling_asks_for_the_window_it_lands_in() {
    let mut axis = band();
    frame(&mut axis);
    assert!(axis.scroll(505.0));
    assert_eq!(
        axis.anchor(),
        ScrollAnchor {
            position: 50,
            offset: 5.0
        }
    );
    // Items 50 to 59 show (the first and last in part), two either side.
    assert_eq!(axis.window_request(), Some(48..62));
    frame(&mut axis);
    let shown = drawn(&axis);
    assert_eq!(shown.first(), Some(&(50, 5.0, 10.0)));
    assert_eq!(shown.last(), Some(&(59, 95.0, 10.0)));
    assert_eq!(shown.len(), 10);
}

#[test]
fn the_strip_lays_items_out_after_the_header_with_the_gap() {
    let mut axis = AxisState::new(AxisConfig::new(5, 10.0).header(4.0).gap(1.0));
    axis.set_extent(100.0);
    frame(&mut axis);
    axis.set_size(Key(1), 20.0);
    axis.layout();
    assert_eq!(
        drawn(&axis),
        vec![
            (0, 4.0, 10.0),
            (1, 15.0, 20.0),
            (2, 36.0, 10.0),
            (3, 47.0, 10.0),
            (4, 58.0, 10.0)
        ]
    );
}

#[test]
fn pins_draw_at_their_edges_and_the_scrolling_strip_skips_them() {
    let mut axis = band();
    frame(&mut axis);
    assert!(axis.pin(Edge::Leading, Key(3)));
    assert!(axis.pin(Edge::Trailing, Key(1)));
    assert!(axis.pin_before(Edge::Leading, Key(5), Some(Key(3))));
    frame(&mut axis);
    assert_eq!(
        axis.pins(Edge::Leading).collect::<Vec<_>>(),
        [Key(5), Key(3)]
    );
    let shown = drawn(&axis);
    // Leading pins in pin order from the header, the trailing pin flush
    // with the far end, and between them the rest from Position 0.
    assert_eq!(&shown[..2], &[(5, 10.0, 10.0), (3, 20.0, 10.0)]);
    assert_eq!(shown.last(), Some(&(1, 90.0, 10.0)));
    let scrolling: Vec<Position> = axis.strip().iter().map(|it| it.position).collect();
    assert_eq!(scrolling, [0, 2, 4, 6, 7, 8]);
    assert_eq!(axis.strip()[0].offset, 30.0);
    assert_eq!((axis.scroll_start(), axis.scroll_end()), (30.0, 90.0));

    // Pinned items stay put as the rest scrolls.
    axis.scroll(1_000.0);
    frame(&mut axis);
    let shown = drawn(&axis);
    assert_eq!(&shown[..2], &[(5, 10.0, 10.0), (3, 20.0, 10.0)]);
    assert_eq!(shown.last(), Some(&(1, 90.0, 10.0)));
    assert_eq!(shown[2].0, 103);

    assert!(axis.unpin(Key(3)));
    frame(&mut axis);
    assert_eq!(axis.pinned_strip(Edge::Leading).len(), 1);
    assert!(!axis.unpin(Key(3)));
}

#[test]
fn a_pin_outside_the_window_draws_once_placed() {
    let mut axis = band();
    frame(&mut axis);
    assert!(axis.pin(Edge::Leading, Key(500)));
    frame(&mut axis);
    assert!(axis.pinned_strip(Edge::Leading).is_empty());
    assert_eq!(axis.pins(Edge::Leading).collect::<Vec<_>>(), [Key(500)]);

    axis.place_pin(Key(500), Some(500));
    // The scrolling Strip leaves its Position out from now on.
    assert!(axis.measure().skipped(500));
    assert_eq!(axis.pinned_at(500), Some(Key(500)));
    frame(&mut axis);
    assert_eq!(drawn(&axis)[0], (500, 10.0, 10.0));
    assert_eq!(axis.strip()[0].offset, 20.0);

    // Gone from the axis, it sleeps until it comes back.
    axis.place_pin(Key(500), None);
    assert!(!axis.measure().skipped(500));
    frame(&mut axis);
    assert!(axis.pinned_strip(Edge::Leading).is_empty());
    assert_eq!(axis.pins(Edge::Leading).count(), 1);
}

#[test]
fn scrolling_to_the_end_ends_the_last_item_at_the_viewport_end() {
    let mut axis = band();
    frame(&mut axis);
    axis.scroll_to(1.0);
    frame(&mut axis);
    assert_eq!(
        axis.anchor(),
        ScrollAnchor {
            position: 991,
            offset: 0.0
        }
    );
    assert_eq!(drawn(&axis).last(), Some(&(999, 90.0, 10.0)));
    assert_eq!(axis.thumb().fraction, 1.0);
    assert!((axis.thumb().size - 0.009).abs() < 1e-6);
    // Past the end stays at the end, and items step back from there.
    assert!(!axis.scroll(50.0));
    assert!(axis.scroll_items(-91));
    assert_eq!(axis.anchor().position, 900);
    assert!(axis.scroll_to_item(0));
    assert_eq!(axis.anchor(), ScrollAnchor::default());
    assert_eq!(axis.thumb().fraction, 0.0);
}

#[test]
fn a_header_must_be_finite_and_not_negative() {
    let mut axis = band();
    assert!(!axis.set_header(-1.0));
    assert!(!axis.set_header(f32::NAN));
    assert_eq!(axis.header(), 10.0);
    assert!(axis.set_header(0.0));
    frame(&mut axis);
    assert_eq!(axis.strip()[0].offset, 0.0);
}

#[test]
fn an_extent_that_is_negative_or_not_finite_counts_as_zero() {
    let mut axis = band();
    frame(&mut axis);
    for bad in [-5.0, f32::NAN, f32::INFINITY] {
        axis.set_extent(100.0);
        assert!(axis.set_extent(bad), "{bad}");
        assert_eq!(axis.extent(), 0.0, "{bad}");
        frame(&mut axis);
        assert!(drawn(&axis).is_empty(), "{bad}");
    }
}

#[test]
fn a_pin_past_a_new_count_is_listed_but_not_drawn() {
    let mut axis = band();
    frame(&mut axis);
    assert!(axis.pin(Edge::Leading, Key(7)));
    frame(&mut axis);
    assert_eq!(axis.pinned_strip(Edge::Leading).len(), 1);
    axis.set_count(5);
    axis.clamp_anchor();
    // Its Position is past the count: still a pin, drawn nowhere.
    assert_eq!(axis.pins(Edge::Leading).collect::<Vec<_>>(), [Key(7)]);
    axis.layout();
    assert!(axis.pinned_strip(Edge::Leading).is_empty());
    frame(&mut axis);
    assert!(axis.pinned_strip(Edge::Leading).is_empty());
    assert_eq!(drawn(&axis).len(), 5);
}

#[test]
fn a_new_count_empties_the_window() {
    let mut axis = band();
    frame(&mut axis);
    axis.set_count(5);
    axis.clamp_anchor();
    assert_eq!(axis.measure().count(), 5);
    assert_eq!(axis.measure().window_len(), 0);
    assert_eq!(axis.window_request(), Some(0..5));
    frame(&mut axis);
    assert_eq!(drawn(&axis).len(), 5);
}

#[test]
fn reveal_scrolls_the_least_distance_to_show_an_item() {
    let mut axis = band();
    frame(&mut axis);
    assert!(axis.reveal(20));
    // Item 20 ends the body: it starts 80 into it.
    assert_eq!(
        axis.anchor(),
        ScrollAnchor {
            position: 12,
            offset: 0.0
        }
    );
    assert!(!axis.reveal(15));
}

/// The scrolling items in order, as a naive model lays them out: every
/// unpinned item's start is the sum of the sizes and Gaps before it.
struct Model {
    sizes: Vec<f32>,
    gap: f32,
    pinned: Vec<bool>,
}

impl Model {
    fn starts(&self) -> Vec<(Position, f64)> {
        let mut at = 0.0;
        let mut starts = Vec::new();
        for (p, &size) in self.sizes.iter().enumerate() {
            if self.pinned[p] {
                continue;
            }
            starts.push((p as Position, at));
            at += f64::from(size) + f64::from(self.gap);
        }
        starts
    }

    /// The scrolling length: unpinned items and the Gaps between them.
    fn total(&self) -> f64 {
        let starts = self.starts();
        starts
            .last()
            .map_or(0.0, |&(p, at)| at + f64::from(self.sizes[p as usize]))
    }

    fn start_of(&self, p: Position) -> f64 {
        self.starts().into_iter().find(|&(q, _)| q == p).unwrap().1
    }
}

/// Whole-unit sizes, so that f32 layout is exact and the model can be.
#[hegel::test(test_cases = 1000)]
fn the_axis_scrolls_and_lays_out_as_a_naive_model_does(tc: TestCase) {
    let count = tc.draw(gs::integers::<u64>().min_value(1).max_value(40));
    let default = tc.draw(gs::integers::<u32>().min_value(1).max_value(20)) as f32;
    let gap = tc.draw(gs::integers::<u32>().max_value(3)) as f32;
    let header = tc.draw(gs::integers::<u32>().max_value(10)) as f32;
    let mut axis = AxisState::new(AxisConfig::new(count, default).header(header).gap(gap));
    let mut sizes = vec![default; count as usize];
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(5)) {
        let p = tc.draw(gs::integers::<u64>().max_value(count - 1));
        let size = tc.draw(gs::integers::<u32>().min_value(1).max_value(30)) as f32;
        axis.set_size(Key(p), size);
        sizes[p as usize] = size;
    }
    // Pins before any Window: each is placed once the Window holds it.
    let mut pinned = vec![false; count as usize];
    let mut lists: [Vec<Position>; 2] = [Vec::new(), Vec::new()];
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(3)) {
        let p = tc.draw(gs::integers::<u64>().max_value(count - 1));
        let edge = tc.draw(gs::sampled_from(vec![Edge::Leading, Edge::Trailing]));
        // At least one item is left to scroll.
        let left = pinned.iter().filter(|&&x| !x).count();
        if pinned[p as usize] || left == 1 {
            continue;
        }
        assert!(axis.pin(edge, Key(p)));
        pinned[p as usize] = true;
        lists[edge.index()].push(p);
    }
    let room: f32 = (lists.iter().flatten())
        .map(|&p| sizes[p as usize] + gap)
        .sum::<f32>()
        + gap;
    let extent = header + room + tc.draw(gs::integers::<u32>().min_value(1).max_value(300)) as f32;
    axis.set_extent(extent);
    let model = Model { sizes, gap, pinned };
    let all: Vec<Key> = (0..count).map(Key).collect();
    axis.set_window(0, &all);
    assert_eq!(axis.window_request(), None);
    axis.clamp_anchor();
    axis.layout();

    let body = f64::from(axis.scroll_end()) - f64::from(axis.scroll_start());
    let max = (model.total() - body).max(0.0);
    let mut expected = 0.0f64;
    for step in 0..tc.draw(gs::integers::<usize>().max_value(8)) {
        let unpinned: Vec<Position> = model.starts().iter().map(|&(p, _)| p).collect();
        match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => {
                let delta = tc.draw(gs::integers::<i32>().min_value(-400).max_value(400));
                axis.scroll(delta as f32);
                expected = (expected + f64::from(delta)).clamp(0.0, max);
            }
            1 => {
                axis.scroll_to(1.0);
                expected = max;
            }
            2 => {
                axis.scroll_to(0.0);
                expected = 0.0;
            }
            _ => {
                let i = tc.draw(gs::integers::<usize>().max_value(unpinned.len() - 1));
                axis.scroll_to_item(unpinned[i]);
                expected = model.start_of(unpinned[i]).min(max);
            }
        }
        axis.layout();
        let anchor = axis.anchor();
        let at = model.start_of(anchor.position) + f64::from(anchor.offset);
        assert_eq!(at, expected, "step {step}: {anchor:?}");

        // The scrolling Strip: every unpinned item overlapping the body,
        // placed by the model.
        let shown: Vec<(Position, f32, f32)> = (model.starts().into_iter())
            .filter(|&(p, start)| {
                let end = start + f64::from(model.sizes[p as usize]);
                end > at && start < at + body
            })
            .map(|(p, start)| {
                let offset = f64::from(axis.scroll_start()) + start - at;
                (p, offset as f32, model.sizes[p as usize])
            })
            .collect();
        let strip: Vec<(Position, f32, f32)> = (axis.strip().iter())
            .map(|it| (it.position, it.offset, it.size))
            .collect();
        assert_eq!(strip, shown, "step {step}");

        // Drawn order: the leading pins, the scrolling Strip, the trailing
        // pins, each pinned Strip laid out from its end of the viewport.
        let order: Vec<Position> = axis.drawn().map(|it| it.position).collect();
        let mut want = lists[0].clone();
        want.extend(strip.iter().map(|s| s.0));
        want.extend(&lists[1]);
        assert_eq!(order, want);
        let mut offset = header;
        for it in axis.pinned_strip(Edge::Leading) {
            assert_eq!(
                (it.offset, it.size),
                (offset, model.sizes[it.position as usize])
            );
            offset += it.size + gap;
        }
        let mut end = extent;
        for it in axis.pinned_strip(Edge::Trailing).iter().rev() {
            assert_eq!(it.end(), end);
            end = it.offset - gap;
        }
    }
}
