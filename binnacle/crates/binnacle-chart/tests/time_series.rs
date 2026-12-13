//! Time series over a fake clock, through the Chart's public API: raw rows
//! and buckets along time, live windows that move with the host's clock and
//! snap their edges, pausing, zoom and pan, range picks, gaps and fills.

use binnacle_chart::{
    Chart, ChartEffect, ChartSpec, Fill, MarkId, SeriesStyle, Surface, TimeSeriesSpec, TimeWindow,
    YChannel,
};
use binnacle_core::{
    Action, AggregateValue, Axis, Bucket, Comparison, ConditionKind, FocusStep, Key, Scalar,
};
use binnacle_format::Timestamp;
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario};

const TIME: Key = Key(0);
const LOAD: Key = Key(1);
const HOST: Key = Key(2);

/// A reading: when, the load (none for a null) and the host.
type Reading = (i64, Option<f64>, &'static str);

/// 2026-01-01 at `h`:`m` UTC, in milliseconds.
fn at(h: i64, m: i64) -> i64 {
    let day = 20_454; // 2026-01-01
    ((day * 24 + h) * 60 + m) * 60_000
}

fn now(h: i64, m: i64) -> Timestamp {
    Timestamp::from_unix_millis(at(h, m))
}

fn scenario(spec: impl Into<ChartSpec>, rows: Vec<Reading>) -> ChartScenario<Reading> {
    let source = MemorySource::<Reading>::new(rows.len(), 3)
        .date_column(TIME, |r: &Reading| Some(r.0))
        .f64_column(LOAD, |r: &Reading| r.1)
        .bytes_column(HOST, |r: &Reading| Some(r.2.as_bytes().into()))
        .text_column(HOST, |r: &Reading| Some(r.2.into()));
    let surface = Surface::new(60.0, 12.0).dots(2.0, 4.0);
    ChartScenario::new(rows, GroupedMemory::new(source), Chart::new(spec), surface)
}

/// Two frames, so a request made in the first is answered in the second.
fn settled(s: &mut ChartScenario<Reading>) -> ChartFrame {
    s.frame();
    s.frame()
}

/// The values of a frame's points, in drawn order.
fn values(f: &ChartFrame) -> Vec<Option<f64>> {
    f.points.iter().map(|p| p.value).collect()
}

fn shown(f: &ChartFrame) -> (i64, i64) {
    let s = f.shown.expect("a time series shows a range");
    // To the second, past the pointer's rounding.
    let ms = |t: Timestamp| ((t.unix_nanos() as f64 / 1e9).round() * 1000.0) as i64;
    (ms(s.from), ms(s.to))
}

fn text(t: &str) -> Action {
    Action::TypeText(t.into())
}

const RIGHT: Action = Action::MoveFocus {
    axis: Axis::Cols,
    by: FocusStep::Item,
    forward: true,
    extend: false,
};

const SHIFT_RIGHT: Action = Action::MoveFocus {
    axis: Axis::Cols,
    by: FocusStep::Item,
    forward: true,
    extend: true,
};

const DOWN: Action = Action::MoveFocus {
    axis: Axis::Rows,
    by: FocusStep::Item,
    forward: true,
    extend: false,
};

fn readings() -> Vec<Reading> {
    vec![
        (at(10, 0), Some(1.0), "a"),
        (at(10, 10), Some(3.0), "a"),
        (at(10, 20), Some(2.0), "a"),
        (at(10, 5), Some(5.0), "b"),
        (at(10, 16), Some(4.0), "b"),
    ]
}

#[test]
fn a_raw_series_draws_a_point_per_row_along_time_a_line_per_series() {
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .series(HOST);
    let mut s = scenario(spec, readings());
    let f = settled(&mut s);
    assert_eq!(f.lines.len(), 2);
    let a = f.line(f.lines[0].series);
    let b = f.line(f.lines[1].series);
    let ys = |p: &[binnacle_chart::PointMark]| p.iter().map(|p| p.value).collect::<Vec<_>>();
    assert_eq!(ys(a), [Some(1.0), Some(3.0), Some(2.0)]);
    assert_eq!(ys(b), [Some(5.0), Some(4.0)]);
    assert!(a.windows(2).all(|w| w[0].x < w[1].x), "along time");
    // Raw marks are rows: each point holds its row's Key.
    let keys: Vec<Key> = a.iter().map(|p| p.key).collect();
    assert_eq!(keys, [Key(0), Key(1), Key(2)]);
    // A higher value sits higher up.
    assert!(a[1].y < a[0].y);
    assert_eq!(f.texts(binnacle_chart::TextStyle::Legend), ["a", "b"]);
    // With no window, it shows from the first row to the last, not live.
    assert_eq!(shown(&f), (at(10, 0), at(10, 20)));
    assert!(!f.shown.unwrap().live);
}

#[test]
fn a_live_window_moves_with_the_host_clock_and_snaps_to_bucket_edges() {
    let spec = TimeSeriesSpec::new(TIME)
        .bucket(Bucket::interval("PT5M", "UTC"))
        .window(TimeWindow::last("PT1H").unwrap());
    let mut s = scenario(spec, readings());
    s.chart.set_now(now(10, 22));
    let f = settled(&mut s);
    // The current bucket ends the window; a whole hour of buckets before.
    assert_eq!(shown(&f), (at(9, 25), at(10, 25)));
    assert!(f.shown.unwrap().live && !f.shown.unwrap().paused);
    s.chart.set_now(now(10, 24));
    assert_eq!(
        shown(&s.frame()),
        (at(9, 25), at(10, 25)),
        "inside a bucket"
    );
    s.chart.set_now(now(10, 26));
    assert_eq!(
        shown(&s.frame()),
        (at(9, 30), at(10, 30)),
        "the next bucket"
    );
}

#[test]
fn a_raw_live_window_snaps_to_dot_columns() {
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .window(TimeWindow::last("PT1H").unwrap());
    let mut s = scenario(spec, readings());
    s.chart.set_now(Timestamp::from_unix_millis(at(10, 22) + 1));
    let f = settled(&mut s);
    let (from, to) = shown(&f);
    assert_eq!(to - from, 3_600_000);
    // 60 cells of 2 dots: a column is 30 s, and the end is the next edge.
    assert_eq!(to, at(10, 22) + 30_000);
}

#[test]
fn rows_age_out_of_a_live_window_through_its_range_condition() {
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .window(TimeWindow::last("PT10M").unwrap());
    let rows: Vec<Reading> = (0..120).map(|m| (at(10, m), Some(m as f64), "a")).collect();
    let mut s = scenario(spec, rows);
    // A second before 10:30: the window ends at the column edge past now.
    let before = |t: Timestamp| Timestamp::from_unix_millis(t.unix_millis() - 1000);
    s.chart.set_now(before(now(10, 30)));
    let f = settled(&mut s);
    let first = f.points.first().and_then(|p| p.value);
    assert_eq!(first, Some(20.0));
    // Only the window and its overscan are read, never every row.
    let read: u64 = (s.reads.iter())
        .filter(|(a, _)| *a == Axis::Rows)
        .map(|(_, r)| r.end - r.start)
        .max()
        .unwrap();
    // 10:20 to 10:30, and five minutes either side.
    assert!(read <= 21, "read {read} rows");
    let range = |s: &ChartScenario<Reading>| {
        let view = s.effects.iter().rev().find_map(|e| match e {
            ChartEffect::ViewRequested(v) => Some(v.clone()),
            _ => None,
        });
        let view = view.expect("a view asked for");
        let conditions = view.rows.filter.conditions.conditions().to_vec();
        conditions.iter().find_map(|c| match c.kind {
            ConditionKind::Compare(Comparison::Between(Scalar::Date(lo), Scalar::Date(hi)))
                if c.key == TIME =>
            {
                Some((lo, hi))
            }
            _ => None,
        })
    };
    // To the second: the window ends at a column edge just past now.
    let near =
        |(lo, hi): (i64, i64), (a, b): (i64, i64)| (lo - a).abs() < 1000 && (hi - b).abs() < 1000;
    assert!(
        near(range(&s).unwrap(), (at(10, 15), at(10, 35))),
        "{:?}",
        range(&s)
    );
    // Time moves on by a window and more: the chart asks again, and the
    // source's notices drop the old rows.
    s.chart.set_now(before(now(11, 0)));
    let f = settled(&mut s);
    assert!(
        near(range(&s).unwrap(), (at(10, 45), at(11, 5))),
        "{:?}",
        range(&s)
    );
    assert_eq!(f.points.first().and_then(|p| p.value), Some(50.0));
    assert_eq!(f.points.last().and_then(|p| p.value), Some(59.0));
}

#[test]
fn pausing_freezes_a_live_window_and_zero_returns_live() {
    let spec = TimeSeriesSpec::new(TIME)
        .bucket(Bucket::interval("PT5M", "UTC"))
        .window(TimeWindow::last("PT1H").unwrap());
    let mut s = scenario(spec, readings());
    s.chart.set_now(now(10, 22));
    settled(&mut s);
    s.chart.pause();
    s.chart.set_now(now(11, 40));
    let f = settled(&mut s);
    assert_eq!(shown(&f), (at(9, 25), at(10, 25)));
    assert!(f.shown.unwrap().paused && !f.shown.unwrap().live);
    s.act(text("0"));
    let f = settled(&mut s);
    assert_eq!(shown(&f), (at(10, 45), at(11, 45)));
    let windows: Vec<Option<TimeWindow>> = (s.take_effects().into_iter())
        .filter_map(|e| match e {
            ChartEffect::WindowChanged(w) => Some(w),
            _ => None,
        })
        .collect();
    assert_eq!(windows.len(), 2, "paused, then live: {windows:?}");
    assert!(matches!(windows[0], Some(TimeWindow::Range { .. })));
    assert_eq!(windows[1], TimeWindow::last("PT1H"));
}

#[test]
fn keys_zoom_about_the_middle_and_pan_by_a_tenth() {
    let spec = TimeSeriesSpec::new(TIME).y(vec![YChannel::field(LOAD)]);
    let mut s = scenario(spec, readings());
    assert_eq!(shown(&settled(&mut s)), (at(10, 0), at(10, 20)));
    s.act(text("+"));
    assert_eq!(shown(&settled(&mut s)), (at(10, 5), at(10, 15)));
    assert!(s.chart.paused());
    s.act(SHIFT_RIGHT);
    assert_eq!(shown(&settled(&mut s)), (at(10, 6), at(10, 16)));
    s.act(text("-"));
    assert_eq!(shown(&settled(&mut s)), (at(10, 1), at(10, 21)));
    s.act(text("0"));
    assert_eq!(shown(&settled(&mut s)), (at(10, 0), at(10, 20)));
    assert!(!s.chart.paused());
}

#[test]
fn the_pointer_zooms_pans_and_drags_to_a_span() {
    let spec = TimeSeriesSpec::new(TIME).y(vec![YChannel::field(LOAD)]);
    let mut s = scenario(spec, readings());
    let f = settled(&mut s);
    let plot = f.plot;
    let px = |ms: i64| plot.x + plot.width * (ms - at(10, 0)) as f32 / (20.0 * 60_000.0);
    // A wheel zooms about the pointer: 10:05 stays where it was.
    s.chart.zoom(px(at(10, 5)), 0.5);
    assert_eq!(
        shown(&settled(&mut s)),
        (at(10, 2) + 30_000, at(10, 12) + 30_000)
    );
    s.act(text("0"));
    settled(&mut s);
    // A shift-wheel pans by its distance across the plot.
    s.chart.pan(plot.width / 4.0);
    assert_eq!(shown(&settled(&mut s)), (at(10, 5), at(10, 25)));
    s.act(text("0"));
    settled(&mut s);
    // A drag zooms to its span and pauses.
    s.chart.zoom_to(px(at(10, 4)), px(at(10, 12)));
    let f = settled(&mut s);
    assert_eq!(shown(&f), (at(10, 4), at(10, 12)));
    assert!(f.shown.unwrap().paused);
    assert_eq!(values(&f), [Some(5.0), Some(3.0)]);
    // A pointer at no number changes nothing.
    s.chart.zoom_to(f32::NAN, px(at(10, 8)));
    s.chart.zoom_to(px(at(10, 8)), f32::INFINITY);
    assert_eq!(shown(&settled(&mut s)), (at(10, 4), at(10, 12)));
}

#[test]
fn a_shift_drag_picks_the_rows_of_raw_marks_in_its_span() {
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .series(HOST);
    let mut s = scenario(spec, readings());
    let f = settled(&mut s);
    let plot = f.plot;
    let px = |ms: i64| plot.x + plot.width * (ms - at(10, 0)) as f32 / (20.0 * 60_000.0);
    s.chart.pick_range(px(at(10, 4)), px(at(10, 12)));
    let effects = s.take_effects();
    // Rows 3 (b at 10:05) and 1 (a at 10:10).
    let picked = effects.iter().find_map(|e| match e {
        ChartEffect::PicksChanged(p) => Some(p.clone()),
        _ => None,
    });
    let mut picked = picked.expect("picks changed");
    picked.sort();
    assert_eq!(picked, [Key(1), Key(3)]);
    let f = s.frame();
    let flagged: Vec<Key> = (f.points.iter())
        .filter(|p| p.flags.picked)
        .map(|p| p.key)
        .collect();
    assert_eq!(flagged.len(), 2);
}

#[test]
fn a_shift_drag_over_buckets_picks_their_slices() {
    let spec = TimeSeriesSpec::new(TIME).bucket(Bucket::interval("PT10M", "UTC"));
    let mut s = scenario(spec, readings());
    let f = settled(&mut s);
    assert_eq!(shown(&f), (at(10, 0), at(10, 30)));
    let plot = f.plot;
    let px = |ms: i64| plot.x + plot.width * (ms - at(10, 0)) as f32 / (30.0 * 60_000.0);
    s.chart.pick_range(px(at(10, 12)), px(at(10, 18)));
    let slices = s.take_effects().into_iter().find_map(|e| match e {
        ChartEffect::SlicesChanged(m) => Some(m),
        _ => None,
    });
    assert_eq!(slices.map(|m| m.len()), Some(1), "the 10:10 bucket");
}

#[test]
fn row_picks_show_on_raw_marks_and_space_and_x_reach_the_row() {
    let spec = TimeSeriesSpec::new(TIME).y(vec![YChannel::field(LOAD)]);
    let mut s = scenario(spec, readings());
    settled(&mut s);
    s.chart.set_picks(vec![Key(2)]);
    let f = s.frame();
    let picked: Vec<Key> = (f.points.iter())
        .filter(|p| p.flags.picked)
        .map(|p| p.key)
        .collect();
    assert_eq!(picked, [Key(2)]);
    assert!(f.damage.overlay && !f.damage.marks);
    // Focus the first point (10:00), then the next along time (10:05).
    s.act(RIGHT);
    s.act(RIGHT);
    s.act(text(" "));
    s.act(Action::OpenRowMenu);
    let effects = s.take_effects();
    assert!(effects.contains(&ChartEffect::PicksChanged(vec![Key(2), Key(3)])));
    assert!(effects.contains(&ChartEffect::RowMenuRequested { row: Key(3) }));
}

#[test]
fn a_bucketed_series_has_no_row_menu_and_activates_a_drill_down() {
    let spec = TimeSeriesSpec::new(TIME).bucket(Bucket::interval("PT10M", "UTC"));
    let mut s = scenario(spec, readings());
    settled(&mut s);
    s.act(RIGHT);
    s.act(Action::OpenRowMenu);
    s.act(Action::Activate);
    let effects = s.take_effects();
    assert!(!(effects.iter()).any(|e| matches!(e, ChartEffect::RowMenuRequested { .. })));
    let drill = effects.iter().find_map(|e| match e {
        ChartEffect::Activated { drill_down, .. } => Some(drill_down.clone()),
        _ => None,
    });
    let conditions = drill.expect("activated").conditions;
    let kinds: Vec<&ConditionKind> = conditions.iter().map(|c| &c.kind).collect();
    assert_eq!(
        kinds,
        [
            &ConditionKind::Compare(Comparison::AtLeast(Scalar::Date(at(10, 0)))),
            &ConditionKind::Compare(Comparison::Less(Scalar::Date(at(10, 10)))),
        ]
    );
}

#[test]
fn focus_steps_along_a_series_and_across_to_the_nearest_on_x() {
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .series(HOST);
    let mut s = scenario(spec, readings());
    let f = settled(&mut s);
    let (a, b) = (f.lines[0].series, f.lines[1].series);
    s.act(RIGHT);
    s.act(RIGHT);
    s.act(RIGHT);
    assert_eq!(
        s.chart.focus(),
        Some(MarkId {
            key: Key(2),
            series: a
        })
    );
    s.act(DOWN);
    // b's nearest to 10:20 is 10:16.
    assert_eq!(
        s.chart.focus(),
        Some(MarkId {
            key: Key(4),
            series: b
        })
    );
    let f = s.frame();
    let tooltip = f.tooltip.expect("the focused mark's tooltip");
    // Every series' value at the focused time: a's nearest is 10:20.
    let rows: Vec<(&str, &str)> = (tooltip.rows.iter())
        .map(|r| (r.title.as_str(), r.value.as_str()))
        .collect();
    assert_eq!(rows, [("a", "2"), ("b", "4")]);
    assert_eq!(tooltip.title, "2026-01-01 10:16");
}

#[test]
fn focus_keeps_its_row_through_updates_and_falls_back_to_the_nearest_on_x() {
    let spec = TimeSeriesSpec::new(TIME).y(vec![YChannel::field(LOAD)]);
    let mut s = scenario(spec, readings());
    settled(&mut s);
    s.act(RIGHT);
    s.act(RIGHT);
    let focused = s.chart.focus().unwrap();
    assert_eq!(focused.key, Key(3));
    s.edit(1, LOAD, |r| r.1 = Some(9.0));
    s.frame();
    assert_eq!(s.chart.focus(), Some(focused));
    // Its point goes (its load is now null): focus moves to the nearest
    // point on x.
    s.edit(3, LOAD, |r| r.1 = None);
    settled(&mut s);
    let key = s.chart.focus().unwrap().key;
    assert!(key == Key(0) || key == Key(1), "{key:?}");
}

#[test]
fn a_null_breaks_the_line_and_so_does_a_gap_past_twice_the_usual_spacing() {
    let spec = TimeSeriesSpec::new(TIME).y(vec![YChannel::field(LOAD)]);
    let rows = vec![
        (at(10, 0), Some(1.0), "a"),
        (at(10, 1), Some(1.0), "a"),
        (at(10, 2), None, "a"),
        (at(10, 3), Some(1.0), "a"),
        (at(10, 4), Some(1.0), "a"),
        (at(10, 7), Some(1.0), "a"),
        (at(10, 8), Some(1.0), "a"),
    ];
    let mut s = scenario(spec, rows);
    let f = settled(&mut s);
    let gaps: Vec<bool> = f.points.iter().map(|p| p.gap).collect();
    assert_eq!(gaps, [false, false, true, false, true, false]);
}

#[test]
fn empty_buckets_fill_zero_for_a_count_and_a_gap_for_an_average() {
    let rows = vec![
        (at(10, 0), Some(1.0), "a"),
        (at(10, 1), Some(3.0), "a"),
        (at(10, 25), Some(5.0), "a"),
    ];
    let bucket = Bucket::interval("PT10M", "UTC");
    let count = TimeSeriesSpec::new(TIME).bucket(bucket.clone());
    let f = settled(&mut scenario(count, rows.clone()));
    assert_eq!(values(&f), [Some(2.0), Some(0.0), Some(1.0)]);
    assert!(f.points.iter().all(|p| !p.gap));
    let average = TimeSeriesSpec::new(TIME)
        .bucket(bucket.clone())
        .y(vec![YChannel::field(LOAD)]);
    let f = settled(&mut scenario(average, rows.clone()));
    assert_eq!(values(&f), [Some(2.0), Some(5.0)]);
    assert_eq!(
        f.points.iter().map(|p| p.gap).collect::<Vec<_>>(),
        [false, true]
    );
    // Filled bucket marks carry a Key of the chart's own making.
    let previous = TimeSeriesSpec::new(TIME)
        .bucket(bucket.clone())
        .y(vec![YChannel::field(LOAD).fill(Fill::Previous)]);
    let f = settled(&mut scenario(previous, rows.clone()));
    assert_eq!(values(&f), [Some(2.0), Some(2.0), Some(5.0)]);
    assert!(f.points[1].key.0 & (1 << 62) != 0);
    let zero = TimeSeriesSpec::new(TIME)
        .bucket(bucket)
        .y(vec![YChannel::field(LOAD).fill(Fill::Zero)]);
    let f = settled(&mut scenario(zero, rows));
    assert_eq!(values(&f), [Some(2.0), Some(0.0), Some(5.0)]);
}

#[test]
fn a_live_count_fills_zeros_across_its_window() {
    let spec = TimeSeriesSpec::new(TIME)
        .bucket(Bucket::interval("PT10M", "UTC"))
        .window(TimeWindow::last("PT1H").unwrap());
    let mut s = scenario(spec, readings());
    s.chart.set_now(now(10, 32));
    let f = settled(&mut s);
    // 09:40 to 10:30, six buckets: two empty, 10:00, 10:10, 10:20, and the
    // current one, empty so far.
    assert_eq!(
        values(&f),
        [
            Some(0.0),
            Some(0.0),
            Some(2.0),
            Some(2.0),
            Some(1.0),
            Some(0.0)
        ]
    );
}

#[test]
fn stacked_series_sit_on_the_ones_before_them() {
    let spec = TimeSeriesSpec::new(TIME)
        .bucket(Bucket::interval("PT10M", "UTC"))
        .series(HOST)
        .style(SeriesStyle::Area)
        .stack(true);
    let mut s = scenario(spec, readings());
    let f = settled(&mut s);
    let (a, b) = (f.line(f.lines[0].series), f.line(f.lines[1].series));
    // b's 10:00 bucket (one row) sits on a's (one row).
    assert_eq!(b[0].base, a[0].y);
    assert!(b[0].y < a[0].y);
    assert!(f.lines.iter().all(|l| l.style == SeriesStyle::Area));
}

#[test]
fn a_bars_style_draws_a_bar_per_bucket_side_by_side() {
    let spec = TimeSeriesSpec::new(TIME)
        .bucket(Bucket::interval("PT10M", "UTC"))
        .series(HOST)
        .style(SeriesStyle::Bars);
    let mut s = scenario(spec, readings());
    let f = settled(&mut s);
    assert!(f.points.is_empty() && f.lines.is_empty());
    // Two series over three buckets.
    assert_eq!(f.bars.len(), 6);
    assert!(f.bars[0].rect.x + f.bars[0].rect.width <= f.bars[3].rect.x + 0.01);
}

#[test]
fn a_linked_filter_and_the_range_both_go_to_the_source() {
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .window(TimeWindow::last("PT1H").unwrap());
    let mut s = scenario(spec, readings());
    s.chart.set_now(now(10, 22));
    let host_a =
        binnacle_core::Condition::one_of(HOST, vec![binnacle_core::Value::Text("a".into())]);
    s.chart.set_linked_filter(vec![host_a.clone()]);
    let f = settled(&mut s);
    assert_eq!(values(&f), [Some(1.0), Some(3.0), Some(2.0)]);
    let view = s.effects.iter().rev().find_map(|e| match e {
        ChartEffect::ViewRequested(v) => Some(v.clone()),
        _ => None,
    });
    let conditions = view.unwrap().rows.filter.conditions.conditions().to_vec();
    assert_eq!(conditions[0], host_a);
    assert_eq!(conditions[1].key, TIME);
}

#[test]
fn a_count_of_rows_plots_nothing_raw() {
    let spec = TimeSeriesSpec::new(TIME).y(vec![YChannel::new(AggregateValue::count())]);
    let f = settled(&mut scenario(spec, readings()));
    assert!(f.points.is_empty());
}
