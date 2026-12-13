//! Random Layouts, with string IDs from a small pool (so lists repeat and
//! layers share IDs) and any text besides.

#![allow(dead_code)]

use binnacle_chart::ColorChoice;
use binnacle_format::interval::Step;
use binnacle_format::palette::{Level as PaintLevel, Rgb};
use binnacle_layout::chart::{
    BarSpec, BinnedChannel, Bins, ChartSpec, Colors, Detail, Duration, Field, Fill, GaugeOptions,
    GaugeSpec, GaugeStyle, HistogramSpec, Options, SeriesStyle, StatSpec, StateTimelineSpec,
    TimeChannel, TimeSeriesOptions, TimeSeriesSpec, Window, YChannel,
};
use binnacle_layout::view::{
    AggregateValue, All, AxisView, Bucket, Comparison, Condition, ConditionKind, Depth, Direction,
    Expand, FilterSpec, Form, GroupedAxis, Grouping, Level, Placement, Scalar, Searched, Shown,
    SortColumn, TextMatch, TextQuery, True, ViewSpec,
};
use binnacle_layout::{Bands, EdgePins, Layout, Order, Pins, Sizes, Version};
use hegel::TestCase;
use hegel::generators as gs;

pub const POOL: [&str; 6] = ["a", "b", "c", "row 1", "é", ""];

pub fn id(tc: &TestCase) -> String {
    match tc.draw(gs::booleans()) {
        true => tc.draw(gs::sampled_from(POOL.to_vec())).to_owned(),
        false => tc.draw(gs::text().max_size(4)),
    }
}

pub fn ids(tc: &TestCase) -> Vec<String> {
    let n = tc.draw(gs::integers::<usize>().max_value(4));
    (0..n).map(|_| id(tc)).collect()
}

/// Any finite number: a JSON document holds no others.
pub fn number(tc: &TestCase) -> f64 {
    tc.draw(gs::floats::<f64>().allow_nan(false).allow_infinity(false))
}

fn text(tc: &TestCase) -> String {
    tc.draw(gs::text().max_size(6))
}

fn many<T>(tc: &TestCase, max: usize, f: impl Fn(&TestCase) -> T) -> Vec<T> {
    let n = tc.draw(gs::integers::<usize>().max_value(max));
    (0..n).map(|_| f(tc)).collect()
}

fn scalar(tc: &TestCase) -> Scalar {
    match tc.draw(gs::booleans()) {
        true => Scalar::Number { value: number(tc) },
        false => Scalar::Date {
            value: tc.draw(
                gs::integers::<i64>()
                    .min_value(-8_640_000_000_000_000)
                    .max_value(8_640_000_000_000_000),
            ) as f64,
        },
    }
}

fn condition(tc: &TestCase) -> Condition<String> {
    let kind = match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => ConditionKind::Text {
            query: TextMatch {
                text: text(tc),
                case_sensitive: tc.draw(gs::booleans()),
                regex: tc.draw(gs::booleans()),
            },
        },
        1 => ConditionKind::OneOf {
            values: many(tc, 3, |tc| tc.draw(gs::booleans()).then(|| text(tc))),
        },
        2 => ConditionKind::Compare {
            comparison: match tc.draw(gs::integers::<u8>().max_value(6)) {
                0 => Comparison::Equal { value: scalar(tc) },
                1 => Comparison::NotEqual { value: scalar(tc) },
                2 => Comparison::Less { value: scalar(tc) },
                3 => Comparison::AtMost { value: scalar(tc) },
                4 => Comparison::Greater { value: scalar(tc) },
                5 => Comparison::AtLeast { value: scalar(tc) },
                _ => Comparison::Between {
                    low: scalar(tc),
                    high: scalar(tc),
                },
            },
        },
        _ => ConditionKind::Native { text: text(tc) },
    };
    Condition {
        id: id(tc),
        kind,
        not: tc.draw(gs::booleans()),
    }
}

pub fn filter(tc: &TestCase) -> FilterSpec<String> {
    let quick = tc.draw(gs::booleans()).then(|| TextQuery {
        text: text(tc),
        case_sensitive: tc.draw(gs::booleans()),
        regex: tc.draw(gs::booleans()),
        searches: match tc.draw(gs::booleans()) {
            true => Searched::Shown(Shown::Shown),
            false => Searched::Items(ids(tc)),
        },
    });
    FilterSpec {
        quick,
        conditions: many(tc, 3, condition),
    }
}

fn axis_view(tc: &TestCase) -> AxisView<String, String> {
    AxisView {
        filter: filter(tc),
        sort: many(tc, 3, |tc| SortColumn {
            id: id(tc),
            direction: tc.draw(gs::sampled_from(vec![
                Direction::Ascending,
                Direction::Descending,
            ])),
        }),
        hidden: ids(tc),
    }
}

fn placement(tc: &TestCase) -> Placement {
    tc.draw(gs::sampled_from(vec![
        Placement::Before,
        Placement::After,
        Placement::Off,
    ]))
}

fn level(tc: &TestCase) -> Level<String> {
    match tc.draw(gs::booleans()) {
        true => Level::Field {
            field: id(tc),
            subtotal: placement(tc),
            bucket: tc.draw(gs::booleans()).then(|| bucket(tc)),
        },
        false => Level::Values { values: True },
    }
}

/// A bucket, named and with parameters as any host might write them.
pub fn bucket(tc: &TestCase) -> Bucket {
    let text = || {
        hegel::one_of!(
            gs::sampled_from(vec![
                "interval".to_string(),
                "width".to_string(),
                "PT1H".to_string(),
                "Europe/Paris".to_string(),
                "2.5".to_string(),
            ]),
            gs::text().max_size(6)
        )
    };
    Bucket {
        name: tc.draw(text()),
        params: tc.draw(gs::vecs(text()).max_size(3)),
    }
}

fn grouped_axis(tc: &TestCase) -> GroupedAxis<String> {
    GroupedAxis {
        grand_total: placement(tc),
        form: tc.draw(gs::sampled_from(vec![Form::Outline, Form::Header])),
        expand: Expand {
            depth: match tc.draw(gs::booleans()) {
                true => Depth::Levels(tc.draw(gs::integers::<u32>())),
                false => Depth::All(All::All),
            },
            except: ids(tc),
        },
    }
}

fn grouping(tc: &TestCase) -> Grouping<String, String, String> {
    Grouping {
        row_levels: many(tc, 3, level),
        col_levels: many(tc, 2, level),
        values: many(tc, 3, |tc| AggregateValue {
            field: tc.draw(gs::booleans()).then(|| id(tc)),
            aggregate: text(tc),
            params: tc.draw(gs::booleans()).then(|| many(tc, 2, text)),
        }),
        slicers: many(tc, 2, condition),
        row_axis: grouped_axis(tc),
        col_axis: grouped_axis(tc),
    }
}

pub fn view(tc: &TestCase) -> ViewSpec<String, String> {
    ViewSpec {
        rows: axis_view(tc),
        cols: axis_view(tc),
        grouping: tc.draw(gs::booleans()).then(|| grouping(tc)),
    }
}

fn edge_pins(tc: &TestCase) -> EdgePins<String> {
    EdgePins {
        leading: ids(tc),
        trailing: ids(tc),
        grand_total: tc.draw(gs::optional(gs::booleans())),
    }
}

pub fn sizes(tc: &TestCase) -> Vec<(String, f64)> {
    many(tc, 4, |tc| (id(tc), number(tc)))
}

/// A Layout with each part set or not.
pub fn layout(tc: &TestCase) -> Layout<String, String> {
    let set = || tc.draw(gs::booleans());
    Layout {
        version: Version,
        view: set().then(|| view(tc)),
        order: set().then(|| Order {
            rows: set().then(|| ids(tc)),
            cols: set().then(|| ids(tc)),
        }),
        pins: set().then(|| Pins {
            rows: edge_pins(tc),
            cols: edge_pins(tc),
        }),
        sizes: set().then(|| Sizes {
            rows: sizes(tc),
            cols: sizes(tc),
        }),
        bands: set().then(|| Bands {
            rows: number(tc),
            cols: number(tc),
        }),
        charts: set().then(|| charts(tc)),
    }
}

/// A Layout's charts: each with an `id`, no two the same.
pub fn charts(tc: &TestCase) -> Vec<ChartSpec<String>> {
    let mut seen = Vec::new();
    let mut charts = many(tc, 3, |tc| chart_spec(tc, Some(text(tc))));
    charts.retain(|c| {
        let id = c.id().unwrap().to_owned();
        let fresh = !seen.contains(&id);
        seen.push(id);
        fresh
    });
    charts
}

fn maybe<T>(tc: &TestCase, f: impl FnOnce(&TestCase) -> T) -> Option<T> {
    tc.draw(gs::booleans()).then(|| f(tc))
}

fn field(tc: &TestCase) -> Field<String> {
    Field::new(id(tc))
}

pub fn aggregate(tc: &TestCase) -> AggregateValue<String> {
    AggregateValue {
        field: maybe(tc, id),
        aggregate: tc.draw(gs::sampled_from(vec![
            "count".to_string(),
            "sum".to_string(),
            "average".to_string(),
            "percentile".to_string(),
        ])),
        params: maybe(tc, |tc| many(tc, 2, text)),
    }
}

pub fn step(tc: &TestCase) -> Step {
    let n = |max| tc.draw(gs::integers::<i64>().min_value(1).max_value(max));
    match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => Step::Millis(n(100 * 365 * 86_400_000)),
        1 => Step::Days(n(3650)),
        2 => Step::Weeks(n(520)),
        _ => Step::Months(n(1200)),
    }
}

pub fn window(tc: &TestCase) -> Window {
    let ms = || {
        gs::integers::<i64>()
            .min_value(-8_640_000_000_000_000)
            .max_value(8_640_000_000_000_000)
    };
    match tc.draw(gs::booleans()) {
        true => Window::Last {
            last: Duration(step(tc)),
        },
        false => {
            let (a, b) = (tc.draw(ms()), tc.draw(ms()));
            Window::Range {
                from: a.min(b),
                to: a.max(b) + 1,
            }
        }
    }
}

fn rgb(tc: &TestCase) -> Rgb {
    let byte = || gs::integers::<u8>();
    Rgb(tc.draw(byte()), tc.draw(byte()), tc.draw(byte()))
}

pub fn color_choice(tc: &TestCase) -> ColorChoice {
    match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => ColorChoice::Color(binnacle_format::palette::Color::both(rgb(tc))),
        1 => ColorChoice::Color(binnacle_format::palette::Color {
            light: rgb(tc),
            dark: rgb(tc),
        }),
        2 => ColorChoice::Level(tc.draw(gs::sampled_from(PaintLevel::ALL.to_vec()))),
        _ => ColorChoice::Palette(tc.draw(gs::integers::<u8>().max_value(5))),
    }
}

pub fn colors(tc: &TestCase) -> Colors {
    let n = tc.draw(gs::integers::<usize>().max_value(3));
    Colors((0..n).fold(binnacle_chart::Colors::default(), |c, _| {
        c.with(id(tc), color_choice(tc))
    }))
}

fn options(tc: &TestCase) -> Options {
    Options { colors: colors(tc) }
}

/// Any Chart Spec, every channel set or not, with identity `name`.
pub fn chart_spec(tc: &TestCase, name: Option<String>) -> ChartSpec<String> {
    let filter = |tc: &TestCase| maybe(tc, filter);
    match tc.draw(gs::integers::<u8>().max_value(5)) {
        0 => ChartSpec::Bar(BarSpec {
            id: name,
            x: maybe(tc, field),
            y: many(tc, 3, aggregate),
            series: maybe(tc, field),
            filter: filter(tc),
            options: options(tc),
        }),
        1 => ChartSpec::Stat(StatSpec {
            id: name,
            value: maybe(tc, aggregate),
            filter: filter(tc),
            options: options(tc),
        }),
        2 => ChartSpec::Gauge(GaugeSpec {
            id: name,
            value: many(tc, 3, aggregate),
            label: maybe(tc, field),
            filter: filter(tc),
            options: GaugeOptions {
                style: maybe(tc, |tc| {
                    tc.draw(gs::sampled_from(vec![
                        GaugeStyle::Gauge,
                        GaugeStyle::BarGauge,
                    ]))
                }),
                min: maybe(tc, number),
                max: maybe(tc, number),
                colors: colors(tc),
            },
        }),
        3 => ChartSpec::TimeSeries(TimeSeriesSpec {
            id: name,
            x: maybe(tc, |tc| TimeChannel {
                field: id(tc),
                bucket: maybe(tc, bucket),
            }),
            y: many(tc, 3, |tc| {
                let v = aggregate(tc);
                YChannel {
                    field: v.field,
                    aggregate: v.aggregate,
                    params: v.params,
                    fill: maybe(tc, |tc| {
                        tc.draw(gs::sampled_from(vec![
                            Fill::Zero,
                            Fill::Gap,
                            Fill::Previous,
                        ]))
                    }),
                }
            }),
            series: maybe(tc, field),
            window: maybe(tc, window),
            filter: filter(tc),
            options: TimeSeriesOptions {
                style: maybe(tc, |tc| {
                    tc.draw(gs::sampled_from(vec![
                        SeriesStyle::Line,
                        SeriesStyle::Area,
                        SeriesStyle::Points,
                        SeriesStyle::Bars,
                    ]))
                }),
                stack: maybe(tc, |tc| tc.draw(gs::booleans())),
                detail: maybe(tc, |tc| {
                    tc.draw(gs::sampled_from(vec![
                        Detail::Auto,
                        Detail::Rows,
                        Detail::Buckets,
                    ]))
                }),
                colors: colors(tc),
            },
        }),
        4 => ChartSpec::Histogram(HistogramSpec {
            id: name,
            value: maybe(tc, |tc| BinnedChannel {
                field: id(tc),
                bins: maybe(tc, |tc| match tc.draw(gs::booleans()) {
                    true => Bins::Width(number(tc)),
                    false => Bins::Count(tc.draw(gs::integers::<u32>())),
                }),
            }),
            series: maybe(tc, field),
            filter: filter(tc),
            options: options(tc),
        }),
        _ => ChartSpec::StateTimeline(StateTimelineSpec {
            id: name,
            time: maybe(tc, field),
            row: maybe(tc, field),
            state: maybe(tc, field),
            end: maybe(tc, field),
            window: maybe(tc, window),
            filter: filter(tc),
            options: options(tc),
        }),
    }
}
