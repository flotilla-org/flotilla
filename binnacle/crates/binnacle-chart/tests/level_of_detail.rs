//! Level of detail through the Chart's public API: a raw time series draws
//! rows while they are at most one a logical column, pixel-wide buckets of
//! first, last, minimum and maximum past that, and switches with
//! hysteresis; `detail` pins either; a bucket's tooltip gives its figures;
//! and panning reads only the columns the chart lacks.

use binnacle_chart::{
    Chart, ChartEffect, ChartSpec, Detail, Resolution, Surface, TimeSeriesSpec, TimeWindow,
    YChannel,
};
use binnacle_core::{Axis, Comparison, ConditionKind, Key, Level, Scalar};
use binnacle_format::Timestamp;
use binnacle_format::interval::Step;
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario};

const TIME: Key = Key(0);
const LOAD: Key = Key(1);
const HOST: Key = Key(2);

/// A reading: when (milliseconds), the load and the host.
type Reading = (i64, Option<f64>, &'static str);

/// 2026-01-01 at `h`:`m` UTC, in milliseconds.
fn at(h: i64, m: i64) -> i64 {
    let day = 20_454;
    ((day * 24 + h) * 60 + m) * 60_000
}

/// A 60 by 12 terminal: 2 by 4 dots a cell, and the dots are logical.
fn scenario(spec: impl Into<ChartSpec>, rows: Vec<Reading>) -> ChartScenario<Reading> {
    let source = MemorySource::<Reading>::new(rows.len(), 3)
        .date_column(TIME, |r: &Reading| Some(r.0))
        .f64_column(LOAD, |r: &Reading| r.1)
        .bytes_column(HOST, |r: &Reading| Some(r.2.as_bytes().into()))
        .text_column(HOST, |r: &Reading| Some(r.2.into()));
    let surface = Surface::new(60.0, 12.0).dots(2.0, 4.0);
    ChartScenario::new(rows, GroupedMemory::new(source), Chart::new(spec), surface)
}

/// Frames until a request made in one is answered and drawn.
fn settled(s: &mut ChartScenario<Reading>) -> ChartFrame {
    for _ in 0..4 {
        s.frame();
    }
    s.frame()
}

fn resolution(f: &ChartFrame) -> Resolution {
    f.shown.expect("a time series shows a range").resolution
}

/// The last view asked for.
fn last_view(s: &ChartScenario<Reading>) -> binnacle_core::ViewSpec {
    let view = s.effects.iter().rev().find_map(|e| match e {
        ChartEffect::ViewRequested(v) => Some(v.clone()),
        _ => None,
    });
    *view.expect("a view asked for")
}

/// The range of time the last view's Conditions hold, from and to.
fn asked(s: &ChartScenario<Reading>) -> (i64, i64) {
    let view = last_view(s);
    let (mut from, mut to) = (None, None);
    for c in view.rows.filter.conditions.conditions() {
        match &c.kind {
            ConditionKind::Compare(Comparison::AtLeast(Scalar::Date(t))) => from = Some(*t),
            ConditionKind::Compare(Comparison::Less(Scalar::Date(t))) => to = Some(*t),
            ConditionKind::Compare(Comparison::Between(Scalar::Date(a), Scalar::Date(b))) => {
                (from, to) = (Some(*a), Some(*b));
            }
            _ => {}
        }
    }
    (from.expect("a start"), to.expect("an end"))
}

/// A reading every `every` milliseconds from 09:00 to 11:00, the load
/// rising and falling.
fn every(every: i64) -> Vec<Reading> {
    let (from, to) = (at(9, 0), at(11, 0));
    (0..)
        .map(|i| from + i * every)
        .take_while(|&t| t < to)
        .map(|t| (t, Some(((t / every) % 17) as f64), "a"))
        .collect()
}

fn spec() -> TimeSeriesSpec {
    TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .window(TimeWindow::last("PT10M").unwrap())
}

#[test]
fn a_dense_series_draws_pixel_wide_buckets_and_zoomed_in_its_rows_again() {
    // A reading a second: 600 in ten minutes over about 100 dot columns.
    let mut s = scenario(spec(), every(1000));
    s.chart.set_now(Timestamp::from_unix_millis(at(10, 30)));
    let f = settled(&mut s);
    let Resolution::Buckets { width_ms, pixel } = resolution(&f) else {
        panic!("dense rows bucket: {:?}", resolution(&f));
    };
    assert!(pixel);
    let columns = (f.plot.width * 2.0).round() as i64;
    // One device column each, across the plot.
    let shown = f.shown.unwrap();
    let span = (shown.to.unix_nanos() - shown.from.unix_nanos()) / 1_000_000;
    assert_eq!(span, i128::from(width_ms * columns));
    let grouping = last_view(&s).grouping.expect("buckets are a Grouping");
    let figures: Vec<&str> = grouping
        .values
        .iter()
        .map(|v| v.aggregate.as_str())
        .collect();
    assert_eq!(figures, ["first", "last", "minimum", "maximum", "count"]);
    // Bucketed by an interval a bucket wide, in UTC, however its seconds
    // are spelled.
    let [
        Level::Field {
            field,
            bucket: Some(bucket),
            ..
        },
    ] = &grouping.row_levels[..]
    else {
        panic!("one bucketed level: {:?}", grouping.row_levels);
    };
    assert_eq!(*field, TIME);
    assert_eq!(bucket.name, "interval");
    assert_eq!(Step::parse(&bucket.params[0]), Some(Step::Millis(width_ms)));
    assert_eq!(bucket.params[1], "UTC");
    // A mark a column at most, never a row each.
    assert!(
        f.points.len() as i64 <= columns,
        "{} points",
        f.points.len()
    );
    assert!(
        f.points.len() as i64 >= columns - 2,
        "{} points",
        f.points.len()
    );
    assert!(f.points.iter().all(|p| p.extent.is_some()));
    // No bucket read holds more than a column's rows.
    let read: u64 = (s.reads.iter())
        .filter(|(a, _)| *a == Axis::Rows)
        .map(|(_, r)| r.end - r.start)
        .max()
        .unwrap();
    // The window and its overscan: two windows of columns, give or take
    // the plot's width as its labels change.
    assert!(read as i64 <= 2 * columns + columns / 10, "read {read}");
    // Zoomed in to 20 seconds: 20 rows over the plot, rows again, which
    // are the source's rows with their Keys.
    let x = |t: i64| {
        let (from, to) = (
            shown.from.unix_nanos() / 1_000_000,
            shown.to.unix_nanos() / 1_000_000,
        );
        f.plot.x + f.plot.width * ((i128::from(t) - from) as f32 / (to - from) as f32)
    };
    s.chart.zoom_to(x(at(10, 25)), x(at(10, 25) + 20_000));
    let f = settled(&mut s);
    assert_eq!(resolution(&f), Resolution::Rows { dense: false });
    assert!(
        (19..=21).contains(&f.points.len()),
        "{} points",
        f.points.len()
    );
    assert!(
        f.points
            .iter()
            .all(|p| p.extent.is_none() && p.key.0 < (1 << 62))
    );
}

#[test]
fn a_series_switches_to_buckets_past_one_row_a_column_and_back_below_seven_tenths() {
    // About 0.8 rows a column: rows, and still rows as more arrive, up to
    // one a column; past it buckets; then back under 0.7, rows.
    let mut s = scenario(spec(), Vec::new());
    s.chart.set_now(Timestamp::from_unix_millis(at(10, 30)));
    let f = settled(&mut s);
    let columns = f64::from(f.plot.width * 2.0).round();
    let window = |n: f64| -> Vec<Reading> {
        // `n` rows a column, spread evenly over the window and its
        // overscan alike.
        let (from, to) = (at(10, 15), at(10, 35));
        let count = (n * columns * 2.0).round() as i64;
        (0..count)
            .map(|i| (from + (to - from) * i / count, Some(1.0), "a"))
            .collect()
    };
    let mut modes = Vec::new();
    for n in [0.8, 0.95, 1.2, 0.9, 0.75, 0.6, 0.8] {
        s.replace(window(n));
        let f = settled(&mut s);
        modes.push(matches!(resolution(&f), Resolution::Buckets { .. }));
    }
    assert_eq!(modes, [false, false, true, true, true, false, false]);
}

#[test]
fn detail_pins_rows_however_dense_or_buckets_however_sparse() {
    let mut s = scenario(spec().detail(Detail::Rows), every(1000));
    s.chart.set_now(Timestamp::from_unix_millis(at(10, 30)));
    let f = settled(&mut s);
    assert_eq!(resolution(&f), Resolution::Rows { dense: true });
    // Every row, none dropped: 600 in the window.
    assert_eq!(f.points.len(), 600);
    let mut s = scenario(spec().detail(Detail::Buckets), every(60_000));
    s.chart.set_now(Timestamp::from_unix_millis(at(10, 30)));
    let f = settled(&mut s);
    assert!(matches!(
        resolution(&f),
        Resolution::Buckets { pixel: true, .. }
    ));
    // Ten readings a minute apart: ten buckets with a row each.
    assert_eq!(f.points.len(), 10);
    let mut s = scenario(spec(), every(60_000));
    s.chart.set_now(Timestamp::from_unix_millis(at(10, 30)));
    let f = settled(&mut s);
    assert_eq!(resolution(&f), Resolution::Rows { dense: false });
}

#[test]
fn a_bucket_tooltip_gives_its_rows_first_last_minimum_and_maximum() {
    let mut s = scenario(spec().detail(Detail::Buckets), every(1000));
    s.chart.set_now(Timestamp::from_unix_millis(at(10, 30)));
    settled(&mut s);
    s.act(binnacle_core::Action::MoveFocus {
        axis: Axis::Cols,
        by: binnacle_core::FocusStep::Item,
        forward: true,
        extend: false,
    });
    let f = s.frame();
    let tip = f.tooltip.clone().expect("the focused bucket's tooltip");
    let row = &tip.rows[0];
    let names: Vec<&str> = row.figures.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["rows", "first", "last", "minimum", "maximum"]);
    // The first bucket: its rows, the readings in it, each a second apart.
    let figures: Vec<&str> = row.figures.iter().map(|(_, v)| v.as_str()).collect();
    let rows: u64 = figures[0].parse().unwrap();
    let Resolution::Buckets { width_ms, .. } = resolution(&f) else {
        panic!()
    };
    assert!(
        rows.abs_diff(width_ms as u64 / 1000) <= 1,
        "{rows} rows in {width_ms} ms"
    );
    assert_eq!(row.value, figures[2], "its value is its last");
    assert!(tip.title.contains(" to "), "its span: {}", tip.title);
}

#[test]
fn panning_bucketed_marks_reads_only_the_columns_newly_in_view() {
    let window = TimeWindow::Range {
        from: Timestamp::from_unix_millis(at(10, 0)),
        to: Timestamp::from_unix_millis(at(10, 10)),
    };
    let spec = spec().window(window).detail(Detail::Buckets);
    let mut s = scenario(spec, every(1000));
    s.chart.set_time_window(Some(window));
    let f = settled(&mut s);
    let Resolution::Buckets { width_ms, .. } = resolution(&f) else {
        panic!()
    };
    let columns = (f.plot.width * 2.0).round() as i64;
    let before = asked(&s);
    let drawn = f.points.len();
    // Within the overscan: nothing asked.
    let views = |s: &ChartScenario<Reading>| {
        (s.effects.iter())
            .filter(|e| matches!(e, ChartEffect::ViewRequested(_)))
            .count()
    };
    let n = views(&s);
    let quarter = f.plot.width / 4.0;
    s.chart.pan(quarter);
    settled(&mut s);
    assert_eq!(views(&s), n, "a pan inside the overscan asks nothing");
    // Past it: only the new columns, as the source counts them.
    s.reads.clear();
    s.chart.pan(2.0 * quarter);
    let f = settled(&mut s);
    let after = asked(&s);
    assert_eq!(after.0, before.1, "the columns after those held");
    let new = (after.1 - after.0) / width_ms;
    assert!(new < columns, "{new} new columns of {columns}");
    let read: u64 = (s.reads.iter())
        .filter(|(a, _)| *a == Axis::Rows)
        .map(|(_, r)| r.end - r.start)
        .max()
        .unwrap();
    assert!(read as i64 <= new, "read {read} buckets for {new} columns");
    assert_eq!(s.source.count(Axis::Rows) as i64, new);
    // And every column still draws, the held and the new.
    assert!(f.points.len() >= drawn - 1, "{} of {drawn}", f.points.len());
}
