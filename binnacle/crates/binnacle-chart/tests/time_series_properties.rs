//! Whatever the rows, the window and the surface, a raw time series pinned
//! to rows draws every row its window holds, inside the plot and in time
//! order, and reads no row far outside it.

use binnacle_chart::{Chart, Detail, Surface, TimeSeriesSpec, TimeWindow, YChannel};
use binnacle_core::{Axis, Key};
use binnacle_format::Timestamp;
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::ChartScenario;
use hegel::TestCase;
use hegel::generators as gs;

/// Seconds past the epoch, a load (none for a null), a series.
type Row = (i64, Option<i64>, i64);

#[hegel::test(test_cases = 150)]
fn a_raw_series_draws_each_row_its_window_holds_inside_the_plot(tc: TestCase) {
    let n = tc.draw(gs::integers::<usize>().min_value(0).max_value(300));
    let rows: Vec<Row> = (0..n)
        .map(|_| {
            let at = tc.draw(gs::integers::<i64>().min_value(0).max_value(100_000));
            let load = tc.draw(gs::optional(
                gs::integers::<i64>().min_value(-1000).max_value(1000),
            ));
            let series = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
            (at, load, series)
        })
        .collect();
    let minutes = tc.draw(gs::integers::<i64>().min_value(1).max_value(2000));
    let now = tc.draw(gs::integers::<i64>().min_value(0).max_value(120_000));
    let width = tc.draw(gs::integers::<u16>().min_value(0).max_value(200));
    let height = tc.draw(gs::integers::<u16>().min_value(0).max_value(50));
    let dots = tc.draw(gs::sampled_from(vec![(1.0, 1.0), (2.0, 4.0), (2.0, 2.0)]));
    let split = tc.draw(gs::booleans());
    let source = GroupedMemory::new(
        MemorySource::<Row>::new(rows.len(), 3)
            .date_column(Key(0), |r: &Row| Some(r.0 * 1000))
            .i64_column(Key(1), |r: &Row| r.1)
            .i64_column(Key(2), |r: &Row| Some(r.2)),
    );
    let window = TimeWindow::last(&format!("PT{minutes}M")).unwrap();
    let mut spec = TimeSeriesSpec::new(Key(0))
        .y(vec![YChannel::field(Key(1))])
        .window(window)
        .detail(Detail::Rows);
    if split {
        spec = spec.series(Key(2));
    }
    let surface = Surface::new(width.into(), height.into()).dots(dots.0, dots.1);
    let mut s = ChartScenario::new(rows.clone(), source, Chart::new(spec), surface);
    s.chart.set_now(Timestamp::from_unix_secs(now));
    s.frame();
    let f = s.frame();
    let p = f.plot;
    for point in &f.points {
        assert!(
            point.x >= p.x - 1e-3 && point.x <= p.x + p.width + 1e-3,
            "{point:?} outside {p:?}"
        );
        assert!(
            point.y >= p.y - 1e-3 && point.y <= p.y + p.height + 1e-3,
            "{point:?} outside {p:?}"
        );
    }
    for line in &f.lines {
        let xs: Vec<f32> = f.points[line.start..line.end].iter().map(|p| p.x).collect();
        assert!(xs.windows(2).all(|w| w[0] <= w[1]), "{xs:?} out of order");
    }
    let Some(shown) = f.shown else {
        // No plot to show it on.
        assert!(f.points.is_empty());
        return;
    };
    let (from, to) = (shown.from.unix_nanos(), shown.to.unix_nanos());
    let span = to - from;
    // A window holds its start and none of its end, the next one's start.
    let inside = |at: i64| (from..to).contains(&(i128::from(at) * 1_000_000_000));
    let held = rows.iter().filter(|r| inside(r.0) && r.1.is_some()).count();
    assert_eq!(f.points.len(), held, "every row the window holds, once");
    // The rows read are the window's and its overscan's.
    let near = |at: i64| {
        let at = i128::from(at) * 1_000_000_000;
        at >= from - span && at <= to + span
    };
    let read: u64 = (s.reads.iter())
        .filter(|(a, _)| *a == Axis::Rows)
        .map(|(_, r)| r.end - r.start)
        .max()
        .unwrap_or(0);
    let nearby = rows.iter().filter(|r| near(r.0)).count() as u64;
    assert!(read <= nearby, "read {read} rows, {nearby} near the window");
}
