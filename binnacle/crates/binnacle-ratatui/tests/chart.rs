//! Charts drawn: block bars to an eighth of a cell, ticks under the bands
//! and beside the value axis, a legend once there are series, a stat's
//! figure, gauges as braille half rings or bars, and the band axis's
//! scrollbar.

use binnacle_chart::{BarSpec, Chart, ChartSpec, GaugeSpec, GaugeStyle, StatSpec, Surface};
use binnacle_core::{AggregateValue, Key};
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_ratatui::{ChartTheme, Keymap, Preset, render_chart};
use binnacle_testkit::chart::{Grouped, frame};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Color;

const STATE: Key = Key(0);
const STAGE: Key = Key(1);
const DELTA: Key = Key(2);

type Job = (&'static str, &'static str);

fn jobs() -> Vec<Job> {
    let mut jobs = Vec::new();
    for (state, stage, n) in [
        ("done", "build", 6),
        ("done", "test", 3),
        ("failed", "test", 2),
        ("queued", "build", 1),
        ("queued", "test", 4),
        ("running", "build", 3),
        ("running", "test", 1),
    ] {
        jobs.extend(std::iter::repeat_n((state, stage), n));
    }
    jobs
}

fn source(jobs: &[Job]) -> GroupedMemory<Job> {
    GroupedMemory::new(
        MemorySource::<Job>::new(jobs.len(), 2)
            .bytes_column(STATE, |j: &Job| Some(j.0.as_bytes().into()))
            .text_column(STATE, |j: &Job| Some(j.0.into()))
            .bytes_column(STAGE, |j: &Job| Some(j.1.as_bytes().into()))
            .text_column(STAGE, |j: &Job| Some(j.1.into())),
    )
}

/// The chart over `jobs()` drawn at `width` by `height`, as its text and,
/// beneath, each cell's series colour as an index (`.` for none).
fn drawn(spec: impl Into<ChartSpec>, width: u16, height: u16) -> String {
    drawn_after(spec, width, height, |_| {})
}

/// As [`drawn`], after `drive` has had the chart between two frames, with
/// a third grid marking the cells drawn in the focus style (`#`).
fn drawn_after(
    spec: impl Into<ChartSpec>,
    width: u16,
    height: u16,
    drive: impl FnOnce(&mut Chart),
) -> String {
    drawn_over(jobs(), spec, width, height, drive)
}

/// As [`drawn_after`], over the rows `jobs`.
fn drawn_over(
    jobs: Vec<Job>,
    spec: impl Into<ChartSpec>,
    width: u16,
    height: u16,
    drive: impl FnOnce(&mut Chart),
) -> String {
    let mut grouped = source(&jobs);
    let mut source = Grouped {
        source: &mut grouped,
        rows: &jobs,
    };
    drawn_from(&mut source, spec, width, height, drive)
}

/// As [`drawn_after`], over `source`.
fn drawn_from(
    source: &mut impl binnacle_testkit::chart::ChartSource,
    spec: impl Into<ChartSpec>,
    width: u16,
    height: u16,
    drive: impl FnOnce(&mut Chart),
) -> String {
    let mut chart = Chart::new(spec);
    let surface = Surface::new(width.into(), height.into()).dots(1.0, 8.0);
    frame(&mut chart, source, surface);
    drive(&mut chart);
    frame(&mut chart, source, surface);
    let snapshot = frame(&mut chart, source, surface);
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    let theme = ChartTheme::ansi();
    render_chart(&snapshot, &theme, area, &mut buf);
    let (mut text, mut colours, mut focus) = (String::new(), String::new(), String::new());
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
        for x in 0..width {
            focus.push(if buf[(x, y)].bg == theme.focus.bg.unwrap() {
                '#'
            } else {
                '.'
            });
        }
        focus.push('\n');
    }
    match focus.contains('#') {
        true => format!("{text}\n{colours}\n{focus}"),
        false => format!("{text}\n{colours}"),
    }
}

#[test]
fn a_count_by_state_draws_one_bar_a_band_in_the_first_colour() {
    insta::assert_snapshot!(drawn(BarSpec::new(STATE), 36, 10));
}

#[test]
fn a_series_splits_each_band_and_adds_a_legend() {
    insta::assert_snapshot!(drawn(BarSpec::new(STATE).series(STAGE), 36, 10));
}

/// Sends `chart` the Actions the Modes preset maps `keys` to.
fn press(chart: &mut Chart, keys: &str) {
    let keymap = Keymap::preset(Preset::Modes);
    for c in keys.chars() {
        let event = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        let action = keymap.action(&event).expect("a binding");
        chart.action(&action);
    }
}

#[test]
fn focus_moves_with_the_modes_keys_and_shows_its_tooltip() {
    let spec = BarSpec::new(STATE).series(STAGE);
    insta::assert_snapshot!(drawn_after(spec, 36, 10, |c| press(c, "llj")));
}

#[test]
fn a_picked_bar_is_shaded_and_a_tooltip_near_the_edge_opens_left() {
    let spec = BarSpec::new(STATE).series(STAGE);
    insta::assert_snapshot!(drawn_after(spec, 36, 10, |c| {
        press(c, "l");
        c.action(&binnacle_core::Action::TypeText(" ".into()));
        press(c, "lll");
    }));
}

#[test]
fn a_stat_draws_its_figure_over_its_title() {
    insta::assert_snapshot!(drawn(StatSpec::new(AggregateValue::count()), 16, 4));
}

#[test]
fn a_gauge_per_state_draws_a_braille_half_ring_filled_to_its_share() {
    let spec = GaugeSpec::new(vec![AggregateValue::count()])
        .label(STATE)
        .range(Some(0.0), Some(10.0));
    insta::assert_snapshot!(drawn(spec, 48, 7));
}

#[test]
fn a_bar_gauge_draws_a_line_per_state_its_fill_across_the_track() {
    let spec = GaugeSpec::new(vec![AggregateValue::count()])
        .label(STATE)
        .range(Some(0.0), Some(10.0))
        .style(GaugeStyle::Bar);
    insta::assert_snapshot!(drawn(spec, 30, 4));
}

#[test]
fn a_bar_chart_of_300_states_scrolled_by_focus_shows_where_it_is() {
    let jobs: Vec<Job> = (0..300)
        .flat_map(|i: usize| {
            let state: &'static str = format!("s{i:03}").leak();
            std::iter::repeat_n((state, "build"), 1 + i % 5)
        })
        .collect();
    let drive = |c: &mut Chart| {
        // Focus to the last band scrolls the axis to its end.
        c.action(&binnacle_core::Action::MoveFocus {
            axis: binnacle_core::Axis::Cols,
            by: binnacle_core::FocusStep::Edge,
            forward: true,
            extend: false,
        });
    };
    insta::assert_snapshot!(drawn_over(jobs, BarSpec::new(STATE), 40, 10, drive));
}

#[test]
fn negative_sums_hang_below_the_zero_line() {
    // Each state's change in queue length: done and failed fell, queued rose.
    let rows: Vec<(&'static str, i64)> = vec![("done", -5), ("failed", -2), ("queued", 3)];
    let mut grouped = GroupedMemory::new(
        MemorySource::<(&'static str, i64)>::new(rows.len(), 3)
            .bytes_column(STATE, |r: &(&str, i64)| Some(r.0.as_bytes().into()))
            .text_column(STATE, |r: &(&str, i64)| Some(r.0.into()))
            .i64_column(DELTA, |r: &(&str, i64)| Some(r.1)),
    );
    let mut source = Grouped {
        source: &mut grouped,
        rows: &rows,
    };
    let sum = BarSpec::new(STATE).y(vec![AggregateValue::of(DELTA, "sum")]);
    insta::assert_snapshot!(drawn_from(&mut source, sum, 36, 12, |_| {}));
}
