//! Colour rules drawn: nine series, the palette's six and then the same
//! colours again, dashed as lines and hatched as bars, with the legend
//! showing which is which; and a declared colour as it is.

use binnacle_chart::{
    BarSpec, Chart, ChartSpec, ColorChoice, Colors, Surface, TimeSeriesSpec, YChannel,
};
use binnacle_core::Key;
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_ratatui::{ChartTheme, render_chart};
use binnacle_testkit::chart::{Grouped, frame};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

/// The chart over `rows` drawn at `width` by `height`, as its text and,
/// beneath, each cell's series colour as an index (`d` for a declared
/// colour, `.` for none).
fn drawn<R>(
    rows: Vec<R>,
    source: MemorySource<R>,
    spec: impl Into<ChartSpec>,
    (width, height): (u16, u16),
    dots: (f32, f32),
) -> String {
    let mut grouped = GroupedMemory::new(source);
    let mut source = Grouped {
        source: &mut grouped,
        rows: &rows,
    };
    let mut chart = Chart::new(spec);
    let surface = Surface::new(width.into(), height.into()).dots(dots.0, dots.1);
    for _ in 0..4 {
        frame(&mut chart, &mut source, surface);
    }
    let snapshot = frame(&mut chart, &mut source, surface);
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    let theme = ChartTheme::dark();
    render_chart(&snapshot, &theme, area, &mut buf);
    let declared = Color::Rgb(0x11, 0x22, 0x33);
    let (mut text, mut colours) = (String::new(), String::new());
    for y in 0..height {
        for x in 0..width {
            let cell = &buf[(x, y)];
            text.push_str(cell.symbol());
            let index = theme.series.iter().position(|&c| c == cell.fg);
            colours.push(match (index, cell.fg) {
                (Some(i), _) => char::from(b'0' + i as u8),
                (None, c) if c == declared => 'd',
                (None, Color::Reset) => '.',
                (None, _) => '?',
            });
        }
        text.push('\n');
        colours.push('\n');
    }
    format!("{text}\n{colours}")
}

const TIME: Key = Key(0);
const LOAD: Key = Key(1);
const HOST: Key = Key(2);

/// When (minutes since the epoch), the load and the host.
type Reading = (i64, f64, String);

#[test]
fn nine_lines_dash_past_six_with_wider_strokes_and_a_legend_of_each() {
    // Each host in its own band, a gentle wave apiece.
    let wave = [0.0, 1.0, 2.0, 1.0];
    let rows: Vec<Reading> = (0..9i64)
        .flat_map(|h| {
            (0..20i64).map(move |m| (m, (h * 5) as f64 + wave[m as usize % 4], format!("h{h}")))
        })
        .collect();
    let source = MemorySource::<Reading>::new(rows.len(), 3)
        .date_column(TIME, |r: &Reading| Some(r.0 * 60_000))
        .f64_column(LOAD, |r: &Reading| Some(r.1))
        .bytes_column(HOST, |r: &Reading| Some(r.2.as_bytes().to_vec().into()))
        .text_column(HOST, |r: &Reading| Some(r.2.clone().into()));
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .series(HOST);
    insta::assert_snapshot!(drawn(rows, source, spec, (60, 16), (2.0, 4.0)));
}

const STATE: Key = Key(0);
const STAGE: Key = Key(1);

type Job = (&'static str, &'static str);

#[test]
fn nine_bar_series_hatch_past_six_and_a_declared_colour_shows_as_it_is() {
    let stages = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    let rows: Vec<Job> = (stages.iter().enumerate())
        .flat_map(|(i, &s)| std::iter::repeat_n(("done", s), i + 1))
        .chain(stages.iter().map(|&s| ("failed", s)))
        .collect();
    let source = MemorySource::<Job>::new(rows.len(), 2)
        .bytes_column(STATE, |j: &Job| Some(j.0.as_bytes().into()))
        .text_column(STATE, |j: &Job| Some(j.0.into()))
        .bytes_column(STAGE, |j: &Job| Some(j.1.as_bytes().into()))
        .text_column(STAGE, |j: &Job| Some(j.1.into()));
    let colors = Colors::default().with("i", ColorChoice::parse("#112233").unwrap());
    let spec = ChartSpec::from(BarSpec::new(STATE).series(STAGE)).with_colors(colors);
    insta::assert_snapshot!(drawn(rows, source, spec, (64, 14), (1.0, 8.0)));
}

#[test]
fn a_declared_colour_on_a_terminal_without_rgb_is_the_nearest_ansi_colour() {
    let rows: Vec<Job> = vec![("done", "a"), ("done", "b")];
    let source = MemorySource::<Job>::new(rows.len(), 2)
        .bytes_column(STATE, |j: &Job| Some(j.0.as_bytes().into()))
        .text_column(STATE, |j: &Job| Some(j.0.into()))
        .bytes_column(STAGE, |j: &Job| Some(j.1.as_bytes().into()))
        .text_column(STAGE, |j: &Job| Some(j.1.into()));
    let colors = Colors::default().with("a", ColorChoice::parse("#FF9900").unwrap());
    let spec = ChartSpec::from(BarSpec::new(STATE).series(STAGE)).with_colors(colors);
    let mut grouped = GroupedMemory::new(source);
    let mut source = Grouped {
        source: &mut grouped,
        rows: &rows,
    };
    let mut chart = Chart::new(spec);
    let surface = Surface::new(20.0, 8.0).dots(1.0, 8.0);
    for _ in 0..4 {
        frame(&mut chart, &mut source, surface);
    }
    let snapshot = frame(&mut chart, &mut source, surface);
    let area = Rect::new(0, 0, 20, 8);
    let mut buf = Buffer::empty(area);
    render_chart(&snapshot, &ChartTheme::ansi(), area, &mut buf);
    let swatch = (0..20)
        .map(|x| &buf[(x, 0)])
        .find(|c| c.symbol() == "■")
        .unwrap();
    assert_eq!(swatch.fg, Color::Yellow, "orange is nearest ANSI yellow");
}
