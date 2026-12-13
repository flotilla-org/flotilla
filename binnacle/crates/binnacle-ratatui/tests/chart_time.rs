//! Charts over time drawn: lines, areas and stacks in braille through the
//! canvas, time ticks under the plot, and histograms in block bars.

use binnacle_chart::{
    Bins, Chart, ChartSpec, HistogramSpec, SeriesStyle, Surface, TimeSeriesSpec, TimeWindow,
    YChannel,
};
use binnacle_core::{Action, Axis, Bucket, FocusStep, Key};
use binnacle_format::Timestamp;
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_ratatui::{ChartTheme, render_chart};
use binnacle_testkit::chart::{Grouped, frame};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

const TIME: Key = Key(0);
const LOAD: Key = Key(1);
const HOST: Key = Key(2);

/// When (minutes past 10:00 on 2026-01-01, UTC), the load and the host.
type Reading = (i64, f64, &'static str);

fn readings() -> Vec<Reading> {
    let mut rows = Vec::new();
    for m in 0..30 {
        let wave = [2.0, 3.0, 5.0, 6.0, 5.0, 3.0][m as usize % 6];
        rows.push((m, wave, "alpha"));
        // beta reports every other minute, and not at all from 12 to 20:
        // its line breaks there.
        if m % 2 == 0 && !(12..20).contains(&m) {
            rows.push((m, 1.0 + (m as f64) / 10.0, "beta"));
        }
    }
    rows
}

fn ms(minutes: i64) -> i64 {
    (20_454 * 1440 + 600 + minutes) * 60_000
}

/// The chart over `rows` drawn at `width` by `height` on a braille surface,
/// as its text and, beneath, each cell's series colour as an index (`.` for
/// none), after `drive` has had it.
fn drawn<R>(
    rows: Vec<R>,
    source: MemorySource<R>,
    spec: impl Into<ChartSpec>,
    (width, height): (u16, u16),
    drive: impl FnOnce(&mut Chart),
) -> String {
    let mut grouped = GroupedMemory::new(source);
    let mut source = Grouped {
        source: &mut grouped,
        rows: &rows,
    };
    let mut chart = Chart::new(spec);
    let surface = Surface::new(width.into(), height.into()).dots(2.0, 4.0);
    // Enough frames for a chart to learn its rows and settle its level
    // of detail.
    for _ in 0..4 {
        frame(&mut chart, &mut source, surface);
    }
    drive(&mut chart);
    frame(&mut chart, &mut source, surface);
    let snapshot = frame(&mut chart, &mut source, surface);
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    let theme = ChartTheme::ansi();
    render_chart(&snapshot, &theme, area, &mut buf);
    let (mut text, mut colours) = (String::new(), String::new());
    for y in 0..height {
        for x in 0..width {
            let cell = &buf[(x, y)];
            text.push_str(cell.symbol());
            let index = theme.series.iter().position(|&c| c == cell.fg);
            colours.push(match (index, cell.fg) {
                (Some(i), _) => char::from(b'0' + i as u8),
                (None, Color::Reset) => '.',
                (None, _) => '?',
            });
        }
        text.push('\n');
        colours.push('\n');
    }
    format!("{text}\n{colours}")
}

fn over_time(spec: TimeSeriesSpec, size: (u16, u16)) -> String {
    let rows = readings();
    let source = MemorySource::<Reading>::new(rows.len(), 3)
        .date_column(TIME, |r: &Reading| Some(ms(r.0)))
        .f64_column(LOAD, |r: &Reading| Some(r.1))
        .bytes_column(HOST, |r: &Reading| Some(r.2.as_bytes().into()))
        .text_column(HOST, |r: &Reading| Some(r.2.into()));
    drawn(rows, source, spec, size, |_| {})
}

#[test]
fn a_raw_line_per_host_in_braille_with_time_ticks() {
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .series(HOST);
    insta::assert_snapshot!(over_time(spec, (48, 12)));
}

#[test]
fn an_area_of_the_average_load_in_five_minute_buckets() {
    let spec = TimeSeriesSpec::new(TIME)
        .bucket(Bucket::interval("PT5M", "UTC"))
        .y(vec![YChannel::field(LOAD)])
        .style(SeriesStyle::Area);
    insta::assert_snapshot!(over_time(spec, (48, 10)));
}

#[test]
fn stacked_areas_of_the_count_per_host() {
    let spec = TimeSeriesSpec::new(TIME)
        .bucket(Bucket::interval("PT5M", "UTC"))
        .series(HOST)
        .style(SeriesStyle::Area)
        .stack(true);
    insta::assert_snapshot!(over_time(spec, (48, 10)));
}

#[test]
fn a_histogram_of_loads_in_block_bars_with_an_empty_bin() {
    let rows = readings();
    let source = MemorySource::<Reading>::new(rows.len(), 3)
        .f64_column(LOAD, |r: &Reading| Some(r.1))
        .bytes_column(HOST, |r: &Reading| Some(r.2.as_bytes().into()))
        .text_column(HOST, |r: &Reading| Some(r.2.into()));
    let spec = HistogramSpec::new(LOAD).bins(Bins::Width(1.0));
    insta::assert_snapshot!(drawn(rows, source, spec, (40, 10), |_| {}));
}

#[test]
fn a_focused_point_shows_its_column_and_every_hosts_value() {
    let rows = readings();
    let source = MemorySource::<Reading>::new(rows.len(), 3)
        .date_column(TIME, |r: &Reading| Some(ms(r.0)))
        .f64_column(LOAD, |r: &Reading| Some(r.1))
        .bytes_column(HOST, |r: &Reading| Some(r.2.as_bytes().into()))
        .text_column(HOST, |r: &Reading| Some(r.2.into()));
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .series(HOST);
    let right = Action::MoveFocus {
        axis: Axis::Cols,
        by: FocusStep::Item,
        forward: true,
        extend: false,
    };
    let drive = |c: &mut Chart| {
        for _ in 0..6 {
            c.action(&right);
        }
        c.action(&Action::TypeText(" ".into()));
    };
    insta::assert_snapshot!(drawn(rows, source, spec, (48, 12), drive));
}

#[test]
fn a_dense_series_draws_pixel_wide_buckets_and_says_so_with_a_buckets_figures() {
    // A reading every two seconds: 600 over twenty minutes, about seven a
    // dot column, so the chart draws a bucket a column, each down from its
    // greatest to its least.
    type Sample = (i64, f64);
    let rows: Vec<Sample> = (0..900)
        .map(|i| {
            let wave = [2.0, 3.0, 5.0, 6.0, 5.0, 3.0][(i / 40) as usize % 6];
            let jitter = [0.0, 0.8, -0.6, 0.3, -0.9, 0.5, -0.2][i as usize % 7];
            (ms(0) + i * 2000, wave + jitter)
        })
        .collect();
    let source = MemorySource::<Sample>::new(rows.len(), 2)
        .date_column(TIME, |r: &Sample| Some(r.0))
        .f64_column(LOAD, |r: &Sample| Some(r.1));
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .window(TimeWindow::Range {
            from: Timestamp::from_unix_millis(ms(0)),
            to: Timestamp::from_unix_millis(ms(20)),
        });
    let right = Action::MoveFocus {
        axis: Axis::Cols,
        by: FocusStep::Item,
        forward: true,
        extend: false,
    };
    let drive = |c: &mut Chart| {
        for _ in 0..12 {
            c.action(&right);
        }
    };
    insta::assert_snapshot!(drawn(rows, source, spec, (48, 14), drive));
}
