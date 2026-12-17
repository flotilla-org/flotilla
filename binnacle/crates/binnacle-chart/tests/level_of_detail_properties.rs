//! Level of detail, for any rows: pixel-wide buckets draw the same pixels
//! as every row would, against a reference rasterizer; and a chart near the
//! threshold never switches while it stays within the hysteresis band.

use std::collections::BTreeSet;

use binnacle_chart::{
    Chart, Detail, PointMark, Resolution, Surface, TimeSeriesSpec, TimeWindow, YChannel,
};
use binnacle_core::Key;
use binnacle_format::Timestamp;
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario};
use hegel::TestCase;
use hegel::generators as gs;

const TIME: Key = Key(0);
const LOAD: Key = Key(1);

/// Milliseconds and a load.
type Reading = (i64, Option<f64>);

/// 2026-01-01 at 10:00 UTC.
const T0: i64 = 1_767_261_600_000;

fn scenario(rows: Vec<Reading>, detail: Detail, surface: Surface) -> ChartScenario<Reading> {
    let source = MemorySource::<Reading>::new(rows.len(), 2)
        .date_column(TIME, |r: &Reading| Some(r.0))
        .f64_column(LOAD, |r: &Reading| r.1);
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .window(TimeWindow::Range {
            from: Timestamp::from_unix_millis(T0),
            to: Timestamp::from_unix_millis(T0 + 60_000),
        })
        .detail(detail);
    ChartScenario::new(rows, GroupedMemory::new(source), Chart::new(spec), surface)
}

fn settled(s: &mut ChartScenario<Reading>) -> ChartFrame {
    for _ in 0..5 {
        s.frame();
    }
    s.frame()
}

fn range(window: (i64, i64)) -> TimeWindow {
    TimeWindow::Range {
        from: Timestamp::from_unix_millis(window.0),
        to: Timestamp::from_unix_millis(window.1),
    }
}

fn shown(f: &ChartFrame) -> (i64, i64) {
    let s = f.shown.expect("a time series shows a range");
    let ms = |t: Timestamp| (t.unix_nanos() / 1_000_000) as i64;
    (ms(s.from), ms(s.to))
}

/// The device pixels a frame's lines light, as a reference rasterizer
/// draws them: each segment lights, in every device column it crosses,
/// the rows its run within that column spans. A point draws from the one
/// before it (unless the line breaks there) to its first value, then down
/// its extent, if it has one.
fn pixels(f: &ChartFrame, dots: (f32, f32)) -> BTreeSet<(i64, i64)> {
    let mut lit = BTreeSet::new();
    let mut segment = |(x0, y0): (f32, f32), (x1, y1): (f32, f32)| {
        let (x0, y0, x1, y1) = (
            f64::from(x0 * dots.0),
            f64::from(y0 * dots.1),
            f64::from(x1 * dots.0),
            f64::from(y1 * dots.1),
        );
        let ((x0, y0), (x1, y1)) = if x0 <= x1 {
            ((x0, y0), (x1, y1))
        } else {
            ((x1, y1), (x0, y0))
        };
        let y_at = |x: f64| match x1 > x0 {
            true => y0 + (y1 - y0) * (x - x0) / (x1 - x0),
            false => y0,
        };
        let (c0, c1) = (x0.floor() as i64, x1.floor() as i64);
        for c in c0..=c1 {
            let (a, b) = ((c as f64).max(x0), ((c + 1) as f64).min(x1));
            let (ya, yb) = match x1 > x0 {
                true => (y_at(a), y_at(b)),
                false => (y0, y1),
            };
            let (lo, hi) = (ya.min(yb).floor() as i64, ya.max(yb).floor() as i64);
            for r in lo..=hi {
                lit.insert((c, r));
            }
        }
    };
    for line in &f.lines {
        let points: &[PointMark] = &f.points[line.start..line.end];
        for (i, p) in points.iter().enumerate() {
            let entry = p.extent.map_or(p.y, |e| e.first);
            match i {
                0 => segment((p.x, entry), (p.x, entry)),
                _ if p.gap => segment((p.x, entry), (p.x, entry)),
                _ => segment((points[i - 1].x, points[i - 1].y), (p.x, entry)),
            }
            if let Some(e) = p.extent {
                segment((p.x, e.low), (p.x, e.high));
            }
            segment((p.x, p.y), (p.x, p.y));
        }
    }
    lit
}

#[hegel::test(test_cases = 80)]
fn pixel_wide_buckets_light_the_pixels_every_row_would(tc: TestCase) {
    let width = tc.draw(gs::integers::<u16>().min_value(16).max_value(80));
    let height = tc.draw(gs::integers::<u16>().min_value(6).max_value(24));
    let dots = tc.draw(gs::sampled_from(vec![(2.0, 4.0), (1.0, 1.0), (2.0, 2.0)]));
    let surface = Surface::new(width.into(), height.into()).dots(dots.0, dots.1);
    let span = tc.draw(gs::integers::<i64>().min_value(5_000).max_value(3_600_000));
    // Rows a column apart, give or take: denser than a column, or sparser.
    let ratio = tc.draw(gs::sampled_from(vec![0.1, 0.25, 0.5, 1.0, 2.0, 3.0]));
    let column = span as f64 / (f64::from(width) * f64::from(dots.0));
    let least = ((column * ratio) as i64).max(1);
    // Each spacing at least `least` and under twice it, so no line breaks
    // at a gap: a gap means the same to rows and to buckets only as far as
    // their spacing can tell, which is not the property here.
    let mut rows = Vec::new();
    let mut t = T0 - span - tc.draw(gs::integers::<i64>().min_value(0).max_value(least));
    while t < T0 + 2 * span && rows.len() < 1500 {
        let load = tc.draw(gs::integers::<i64>().min_value(-40).max_value(40));
        rows.push((t, Some(load as f64)));
        t += least + tc.draw(gs::integers::<i64>().min_value(0).max_value(least - 1));
    }
    let mut buckets = scenario(rows.clone(), Detail::Buckets, surface);
    buckets.chart.set_time_window(Some(range((T0, T0 + span))));
    let f = settled(&mut buckets);
    let Some(Resolution::Buckets { width_ms, .. }) = f.shown.map(|s| s.resolution) else {
        // No plot to draw on.
        return;
    };
    // Both show the window the buckets snap to, a whole number of columns.
    let window = shown(&f);
    let columns = (f.plot.width * dots.0).round() as i64;
    assert_eq!(window.1 - window.0, columns * width_ms, "{window:?}");
    // The bucketed chart pinned to the window it snapped to, and a chart of
    // every row showing it.
    buckets.chart.set_time_window(Some(range(window)));
    let mut each = scenario(rows, Detail::Rows, surface);
    each.chart.set_time_window(Some(range(window)));
    let (b, r) = (settled(&mut buckets), settled(&mut each));
    assert_eq!(shown(&b), window, "an aligned window stays as it is");
    assert_eq!(shown(&r), window);
    // The same values scale both, but a bucketed plot's margin keeps the
    // widest its labels have been, which only matches a fresh chart's
    // where the labels never narrowed.
    tc.assume(b.plot == r.plot);
    assert!(
        b.points.len() as i64 <= columns,
        "a bucket a column at most"
    );
    assert_eq!(pixels(&b, dots), pixels(&r, dots));
}

#[hegel::test(test_cases = 60)]
fn near_the_threshold_a_chart_never_switches_within_the_band(tc: TestCase) {
    let width = tc.draw(gs::integers::<u16>().min_value(24).max_value(80));
    let surface = Surface::new(width.into(), 12.0).dots(2.0, 4.0);
    let span = 600_000;
    let mut s = scenario(Vec::new(), Detail::Auto, surface);
    s.chart.set_time_window(Some(range((T0, T0 + span))));
    let f = settled(&mut s);
    let columns = f64::from(f.plot.width * 2.0).round();
    // `n` rows a column, evenly over the window and its overscan.
    let rows = |n: f64| -> Vec<Reading> {
        let (from, to) = (T0 - span / 2, T0 + span + span / 2);
        let count = (n * columns * 2.0).round() as i64;
        (0..count)
            .map(|i| (from + (to - from) * i / count.max(1), Some(1.0)))
            .collect()
    };
    let bucketed =
        |f: &ChartFrame| matches!(f.shown.unwrap().resolution, Resolution::Buckets { .. });
    // From either side of the band...
    let dense = tc.draw(gs::booleans());
    s.replace(rows(if dense { 1.5 } else { 0.4 }));
    let f = settled(&mut s);
    assert_eq!(bucketed(&f), dense);
    // ...however the rows wander within it, it stays as it was.
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    for _ in 0..steps {
        let n = tc.draw(gs::integers::<u32>().min_value(76).max_value(94));
        s.replace(rows(f64::from(n) / 100.0));
        let f = settled(&mut s);
        assert_eq!(bucketed(&f), dense, "at {n} hundredths a column");
    }
}
