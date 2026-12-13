//! Inference and schema metadata through the Chart's public API: the
//! charts a schema suggests and only where the source can answer them,
//! partial specs filled, unavailable and not-applied channels, value axes
//! by unit, the zero rule, thresholds painting by level, and a time field's
//! declared spacing.

use binnacle_chart::{
    BarSpec, Chart, ChartField, ChartSchema, ChartSpec, Detail, FieldKind, FieldSupport, GaugeSpec,
    GroupingSupport, HistogramSpec, Missing, Paint, SchemaField, Score, StatSpec,
    StateTimelineSpec, Surface, TimeSeriesSpec, YChannel, check, fill, suggest,
};
use binnacle_core::{Aggregate, AggregateValue, BucketKind, Key};
use binnacle_format::Role;
use binnacle_format::facts::{
    CategoryFacts, DefaultAggregate, FieldFacts, NaturalRange, Threshold,
};
use binnacle_format::interval::Step;
use binnacle_format::palette::Level;
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario};

const ID: Key = Key(0);
const STATE: Key = Key(1);
const SINCE: Key = Key(2);
const FINISHED: Key = Key(3);
const UPDATED: Key = Key(4);
const LATENCY: Key = Key(5);
const BYTES: Key = Key(6);
const REGION: Key = Key(7);
const TEMP: Key = Key(8);

fn categories(values: &[(&str, Option<Level>)]) -> Vec<CategoryFacts> {
    (values.iter())
        .map(|(v, level)| CategoryFacts {
            value: (*v).into(),
            level: *level,
            color: None,
        })
        .collect()
}

fn measure(aggregate: &str) -> FieldFacts {
    let mut facts = FieldFacts::default();
    facts.aggregate = Some(DefaultAggregate {
        name: aggregate.into(),
        params: Vec::new(),
    });
    facts
}

fn field(key: Key, name: &str, kind: FieldKind, roles: &[Role], unit: Option<&str>) -> SchemaField {
    let mut title: Vec<char> = name.chars().collect();
    title[0] = title[0].to_ascii_uppercase();
    SchemaField {
        key,
        name: name.into(),
        field: ChartField {
            title: title.into_iter().collect(),
            unit: unit.map(String::from),
            role: roles.first().copied().unwrap_or_default(),
            ..ChartField::default()
        },
        kind,
        roles: roles.to_vec(),
    }
}

/// Convoys: a key, a state with levels, when the state began and when the
/// run finished, when the row last changed, latency in milliseconds (an
/// averaged measure with a range and thresholds), bytes (a summed one),
/// a region with three values, and a temperature.
fn convoys() -> ChartSchema {
    let mut state = field(STATE, "state", FieldKind::Text, &[Role::State], None);
    state.field.facts.categories = categories(&[
        ("running", Some(Level::Ok)),
        ("failed", Some(Level::Critical)),
        ("idle", None),
    ]);
    let mut finished = field(FINISHED, "finished", FieldKind::Time, &[Role::End], None);
    finished.field.facts.start = Some("since".into());
    let mut latency = field(LATENCY, "latency", FieldKind::Number, &[], Some("ms"));
    latency.field.facts = measure("average");
    latency.field.facts.range = Some(NaturalRange {
        min: Some(0.0),
        max: Some(2000.0),
    });
    latency.field.facts.thresholds = vec![
        Threshold {
            value: 500.0,
            level: Level::Warn,
        },
        Threshold {
            value: 1000.0,
            level: Level::Critical,
        },
    ];
    let mut bytes = field(BYTES, "bytes", FieldKind::Number, &[], Some("By"));
    bytes.field.facts = measure("sum");
    let mut region = field(REGION, "region", FieldKind::Text, &[], None);
    region.field.facts.categories = categories(&[("north", None), ("south", None), ("west", None)]);
    let mut temp = field(TEMP, "temp", FieldKind::Number, &[], Some("Cel"));
    temp.field.facts = measure("average");
    ChartSchema {
        fields: vec![
            field(ID, "id", FieldKind::Text, &[], None),
            state,
            field(SINCE, "since", FieldKind::Time, &[Role::Since], None),
            finished,
            field(UPDATED, "updated", FieldKind::Time, &[Role::Time], None),
            latency,
            bytes,
            region,
            temp,
        ],
        primary_key: vec![ID],
    }
}

fn aggregates(names: &[&str]) -> Vec<Aggregate> {
    names.iter().map(|n| Aggregate::new(*n)).collect()
}

/// What a grouping source answers over convoys: groups by state and
/// region, every figure M4 needs over latency, sums of bytes, interval
/// buckets over `updated` and width buckets over latency.
fn answered() -> GroupingSupport {
    let mut support = GroupingSupport::default();
    let groups = FieldSupport {
        group: true,
        pivot: true,
        ..FieldSupport::default()
    };
    support.fields.insert(STATE, groups.clone());
    support.fields.insert(REGION, groups.clone());
    support.fields.insert(ID, groups);
    support.fields.insert(
        LATENCY,
        FieldSupport {
            aggregates: aggregates(&["average", "first", "last", "minimum", "maximum"]),
            buckets: vec![BucketKind::new("width", vec!["width".into()])],
            ..FieldSupport::default()
        },
    );
    support.fields.insert(
        BYTES,
        FieldSupport {
            aggregates: aggregates(&["sum"]),
            ..FieldSupport::default()
        },
    );
    support.fields.insert(
        UPDATED,
        FieldSupport {
            buckets: vec![BucketKind::new("interval", vec!["duration".into()])],
            ..FieldSupport::default()
        },
    );
    support
}

fn kinds(suggestions: &[binnacle_chart::Suggestion]) -> Vec<(String, Score, String)> {
    (suggestions.iter())
        .map(|s| {
            let kind = match &s.spec {
                ChartSpec::Bar(b) => format!("bar by #{}", b.x.0),
                ChartSpec::Stat(st) => format!("stat {}", st.value.aggregate),
                ChartSpec::Gauge(_) => "gauge".to_owned(),
                ChartSpec::TimeSeries(ts) => {
                    format!("time-series of #{}", ts.y[0].value.field.unwrap().0)
                }
                ChartSpec::Histogram(h) => format!("histogram of #{}", h.value.0),
                ChartSpec::StateTimeline(_) => "state-timeline".to_owned(),
                other => format!("{other:?}"),
            };
            (kind, s.score, s.reason.clone())
        })
        .collect()
}

#[test]
fn a_schema_suggests_each_rules_chart_ranked_with_its_reason() {
    let got = suggest(&convoys(), &answered());
    let want = [
        ("bar by #1", Score::Best, "how many rows are in each State"),
        (
            "time-series of #5",
            Score::Best,
            "Latency over Updated, bucketed when dense",
        ),
        (
            "time-series of #6",
            Score::Best,
            "Bytes over Updated, bucketed when dense",
        ),
        (
            "time-series of #8",
            Score::Best,
            "Temp over Updated, bucketed when dense",
        ),
        (
            "state-timeline",
            Score::Good,
            "each Id's State over time, from Since",
        ),
        ("gauge", Score::Good, "average of Latency within its range"),
        ("stat average", Score::Ok, "the average of Latency"),
        ("histogram of #5", Score::Ok, "how Latency is spread"),
        ("stat sum", Score::Ok, "the sum of Bytes"),
        ("bar by #7", Score::Ok, "how many rows have each Region"),
    ];
    let want: Vec<(String, Score, String)> = (want.iter())
        .map(|(k, s, r)| ((*k).to_owned(), *s, (*r).to_owned()))
        .collect();
    assert_eq!(kinds(&got), want);
    assert_eq!(Score::Good.name(), "good");
    // The specs themselves: what each channel names.
    let ChartSpec::StateTimeline(st) = &got[4].spec else {
        panic!("a timeline")
    };
    assert_eq!(
        (st.row, st.state, st.time, st.end),
        (ID, STATE, Some(SINCE), Some(FINISHED))
    );
    let ChartSpec::TimeSeries(latency) = &got[1].spec else {
        panic!("a time series")
    };
    assert_eq!((latency.x, latency.series), (UPDATED, Some(ID)));
    assert_eq!(
        latency.detail,
        Detail::Auto,
        "the source answers M4 for latency"
    );
    let ChartSpec::TimeSeries(bytes) = &got[2].spec else {
        panic!("a time series")
    };
    assert_eq!(bytes.detail, Detail::Rows, "but not for bytes");
    let ChartSpec::Gauge(gauge) = &got[5].spec else {
        panic!("a gauge")
    };
    assert_eq!((gauge.min, gauge.max), (Some(0.0), Some(2000.0)));
    assert_eq!(gauge.value, [AggregateValue::of(LATENCY, "average")]);
}

#[test]
fn a_source_that_answers_no_groupings_gets_only_raw_charts() {
    let got = suggest(&convoys(), &GroupingSupport::default());
    let kinds: Vec<String> = kinds(&got).into_iter().map(|k| k.0).collect();
    assert_eq!(
        kinds,
        [
            "time-series of #5",
            "time-series of #6",
            "time-series of #8",
            "state-timeline"
        ]
    );
    for s in &got {
        if let ChartSpec::TimeSeries(ts) = &s.spec {
            assert_eq!(ts.detail, Detail::Rows, "no buckets without M4");
        }
    }
}

#[test]
fn a_schema_without_states_measures_or_times_suggests_nothing() {
    let schema = ChartSchema {
        fields: vec![field(ID, "id", FieldKind::Text, &[], None)],
        primary_key: vec![ID],
    };
    assert!(suggest(&schema, &answered()).is_empty());
    // A state with no categories or levels is no state to count.
    let mut bare = convoys();
    bare.fields[1].field.facts.categories.clear();
    let got = suggest(&bare, &answered());
    assert!(
        kinds(&got)
            .iter()
            .all(|k| k.0 != "bar by #1" && k.0 != "state-timeline")
    );
}

#[test]
fn partial_specs_fill_their_missing_channels_by_the_same_rules() {
    let schema = convoys();
    let ts = fill(
        TimeSeriesSpec::new(UPDATED)
            .y(vec![YChannel::field(LATENCY)])
            .into(),
        &schema,
    );
    let ChartSpec::TimeSeries(ts) = ts else {
        panic!()
    };
    assert_eq!(ts.series, Some(ID), "the primary key less the time");
    let kept = fill(
        TimeSeriesSpec::new(UPDATED)
            .y(vec![YChannel::field(LATENCY)])
            .series(REGION)
            .into(),
        &schema,
    );
    let ChartSpec::TimeSeries(kept) = kept else {
        panic!()
    };
    assert_eq!(
        kept.series,
        Some(REGION),
        "a channel the spec names is kept"
    );
    // A long table keyed by time too: the key less the time is the series,
    // and with more than one field left there is none.
    let mut long = schema.clone();
    long.primary_key = vec![UPDATED, ID];
    let series = |schema: &ChartSchema| match fill(
        TimeSeriesSpec::new(UPDATED)
            .y(vec![YChannel::field(LATENCY)])
            .into(),
        schema,
    ) {
        ChartSpec::TimeSeries(ts) => ts.series,
        _ => panic!(),
    };
    assert_eq!(series(&long), Some(ID));
    long.primary_key = vec![UPDATED, ID, REGION];
    assert_eq!(series(&long), None);

    let gauge = fill(
        GaugeSpec::new(vec![AggregateValue::of(LATENCY, "average")]).into(),
        &schema,
    );
    let ChartSpec::Gauge(gauge) = gauge else {
        panic!()
    };
    assert_eq!((gauge.min, gauge.max), (Some(0.0), Some(2000.0)));
    let set = fill(
        GaugeSpec::new(vec![AggregateValue::of(LATENCY, "average")])
            .range(None, Some(10.0))
            .into(),
        &schema,
    );
    let ChartSpec::Gauge(set) = set else { panic!() };
    assert_eq!((set.min, set.max), (None, Some(10.0)));

    let timeline = fill(StateTimelineSpec::new(ID, STATE).into(), &schema);
    let ChartSpec::StateTimeline(timeline) = timeline else {
        panic!()
    };
    assert_eq!((timeline.time, timeline.end), (Some(SINCE), Some(FINISHED)));
    // With no `since` field the run starts at the `time` field, which no
    // end field pairs with.
    let mut no_since = schema.clone();
    no_since.fields.retain(|f| f.key != SINCE);
    let timeline = fill(StateTimelineSpec::new(ID, STATE).into(), &no_since);
    let ChartSpec::StateTimeline(timeline) = timeline else {
        panic!()
    };
    assert_eq!((timeline.time, timeline.end), (Some(UPDATED), None));
}

fn missing(channel: &'static str, field: Option<Key>, why: &str) -> Missing {
    Missing {
        channel,
        field,
        why: why.into(),
    }
}

#[test]
fn a_required_channel_the_source_cannot_give_is_unavailable_and_an_optional_one_not_applied() {
    let (schema, support) = (convoys(), answered());
    let gone = check(&BarSpec::new(Key(99)).into(), &schema, &support);
    assert_eq!(
        gone.unavailable,
        [missing("x", Some(Key(99)), "no such field")]
    );

    let ungrouped = check(&BarSpec::new(TEMP).into(), &schema, &support);
    assert_eq!(
        ungrouped.unavailable,
        [missing("x", Some(TEMP), "the source cannot group by it")]
    );

    let median = check(
        &StatSpec::new(AggregateValue::of(LATENCY, "median")).into(),
        &schema,
        &support,
    );
    assert_eq!(
        median.unavailable,
        [missing(
            "value",
            Some(LATENCY),
            "the source does not offer median"
        )]
    );

    let series = check(
        &BarSpec::new(STATE).series(Key(98)).into(),
        &schema,
        &support,
    );
    assert!(series.unavailable.is_empty());
    assert_eq!(
        series.not_applied,
        [missing("series", Some(Key(98)), "no such field")]
    );
    let ChartSpec::Bar(applied) = series.applied else {
        panic!()
    };
    assert_eq!(applied.series, None, "drawn without it");

    let unbinned = check(&HistogramSpec::new(BYTES).into(), &schema, &support);
    assert_eq!(
        unbinned.unavailable,
        [missing("value", Some(BYTES), "the source cannot bin it")]
    );

    let no_start = check(&StateTimelineSpec::new(ID, STATE).into(), &schema, &support);
    assert_eq!(
        no_start.unavailable,
        [missing("time", None, "no field names when a run starts")]
    );
    let no_end = check(
        &StateTimelineSpec::new(ID, STATE)
            .time(SINCE)
            .end(Key(97))
            .into(),
        &schema,
        &support,
    );
    assert_eq!(
        no_end.not_applied,
        [missing("end", Some(Key(97)), "no such field")]
    );
}

#[test]
fn a_measure_in_a_third_unit_is_not_applied_and_the_others_drawn() {
    let spec = TimeSeriesSpec::new(UPDATED).y(vec![
        YChannel::field(LATENCY),
        YChannel::field(BYTES),
        YChannel::field(TEMP),
    ]);
    let got = check(&spec.into(), &convoys(), &answered());
    assert!(got.unavailable.is_empty());
    assert_eq!(
        got.not_applied,
        [missing(
            "y",
            Some(TEMP),
            "a third unit: a chart has two value axes at most"
        )]
    );
    let ChartSpec::TimeSeries(applied) = got.applied else {
        panic!()
    };
    let fields: Vec<Key> = applied.y.iter().filter_map(|y| y.value.field).collect();
    assert_eq!(fields, [LATENCY, BYTES]);
    // A unit compatible with one already on an axis shares it.
    let mut schema = convoys();
    schema.fields[8].field.unit = Some("s".into());
    let spec = TimeSeriesSpec::new(UPDATED).y(vec![
        YChannel::field(LATENCY),
        YChannel::field(BYTES),
        YChannel::field(TEMP),
    ]);
    assert!(
        check(&spec.into(), &schema, &answered())
            .not_applied
            .is_empty()
    );
}

/// A reading: minutes past 10:00, two numbers and a region.
type Reading = (i64, f64, f64, &'static str);

fn minutes(m: i64) -> i64 {
    (20_454 * 1440 + 600 + m) * 60_000
}

/// A chart over readings whose time is `UPDATED`, first number `a` and
/// second `b`, region `REGION`, with `schema` set before the first frame.
fn scenario(
    spec: impl Into<ChartSpec>,
    rows: Vec<Reading>,
    schema: &ChartSchema,
) -> ChartScenario<Reading> {
    let source = MemorySource::<Reading>::new(rows.len(), 4)
        .date_column(UPDATED, |r: &Reading| Some(minutes(r.0)))
        .f64_column(LATENCY, |r: &Reading| Some(r.1))
        .f64_column(BYTES, |r: &Reading| Some(r.2))
        .f64_column(TEMP, |r: &Reading| Some(r.2))
        .bytes_column(REGION, |r: &Reading| Some(r.3.as_bytes().into()))
        .text_column(REGION, |r: &Reading| Some(r.3.into()));
    let mut chart = Chart::new(spec);
    chart.set_schema(schema, &answered());
    let surface = Surface::new(60.0, 16.0).dots(2.0, 4.0);
    ChartScenario::new(rows, GroupedMemory::new(source), chart, surface)
}

fn settled(s: &mut ChartScenario<Reading>) -> ChartFrame {
    s.frame();
    s.frame();
    s.frame()
}

/// Each line's points' y, by the line's place in the frame.
fn heights(f: &ChartFrame) -> Vec<Vec<f32>> {
    (f.lines.iter())
        .map(|l| f.points[l.start..l.end].iter().map(|p| p.y).collect())
        .collect()
}

#[test]
fn an_unavailable_chart_names_its_missing_field_and_draws_nothing() {
    let rows = vec![(0, 1.0, 2.0, "north")];
    let spec = BarSpec::new(Key(99));
    let mut s = scenario(spec, rows, &convoys());
    let f = settled(&mut s);
    assert_eq!(
        f.unavailable,
        [missing("x", Some(Key(99)), "no such field")]
    );
    assert!(f.bars.is_empty() && f.texts.is_empty());
    // A filled spec is what the chart would save.
    let rows = vec![(0, 1.0, 2.0, "north")];
    let mut s = scenario(StateTimelineSpec::new(ID, STATE), rows, &convoys());
    let ChartSpec::StateTimeline(saved) = s.chart.spec().clone() else {
        panic!()
    };
    assert_eq!(saved.time, Some(SINCE));
    assert!(settled(&mut s).unavailable.is_empty());
}

#[test]
fn compatible_units_share_an_axis_and_another_unit_takes_the_right() {
    // Latency in ms and the same latency in s: one axis, the lines on
    // top of each other.
    let mut schema = convoys();
    schema.fields[6].field.unit = Some("s".into());
    let rows: Vec<Reading> = (0..20)
        .map(|m| {
            let ms = 400.0 + 100.0 * (m % 7) as f64;
            (m, ms, ms / 1000.0, "north")
        })
        .collect();
    let spec =
        || TimeSeriesSpec::new(UPDATED).y(vec![YChannel::field(LATENCY), YChannel::field(BYTES)]);
    let mut s = scenario(spec(), rows.clone(), &schema);
    let f = settled(&mut s);
    let h = heights(&f);
    assert_eq!(h.len(), 2);
    assert_eq!(h[0], h[1], "1.5 s sits where 1500 ms does");
    let right = |f: &ChartFrame| {
        (f.texts.iter())
            .filter(|t| t.x >= f.plot.x + f.plot.width)
            .count()
    };
    assert_eq!(right(&f), 0, "one axis");

    // Bytes in By take a second axis, with ticks right of the plot: each
    // line's highest point is near the top of the plot on its own axis.
    let rows: Vec<Reading> = (0..20)
        .map(|m| {
            (
                m,
                1000.0 + 100.0 * (m % 7) as f64,
                10.0 + (m % 5) as f64,
                "north",
            )
        })
        .collect();
    let mut s = scenario(spec(), rows, &convoys());
    let f = settled(&mut s);
    assert!(right(&f) >= 2, "ticks right of the plot");
    for line in heights(&f) {
        let top = line.iter().copied().fold(f32::INFINITY, f32::min);
        assert!(
            top < f.plot.y + f.plot.height * 0.3,
            "the line's top {top} reaches the top of its axis in {:?}",
            f.plot
        );
    }
}

/// The value ticks left of the plot, as numbers.
fn left_ticks(f: &ChartFrame) -> Vec<f64> {
    (f.texts.iter())
        .filter(|t| t.x + t.width <= f.plot.x && t.y < f.plot.y + f.plot.height)
        .filter_map(|t| t.text.replace(',', "").parse().ok())
        .collect()
}

#[test]
fn an_averaged_measures_axis_spans_its_values_and_a_summed_ones_starts_at_zero() {
    let mut schema = convoys();
    for f in &mut schema.fields {
        f.field.unit = None;
    }
    let rows: Vec<Reading> = (0..20)
        .map(|m| {
            (
                m,
                1000.0 + 10.0 * (m % 7) as f64,
                1000.0 + 10.0 * (m % 7) as f64,
                "north",
            )
        })
        .collect();
    let mut averaged = scenario(
        TimeSeriesSpec::new(UPDATED).y(vec![YChannel::field(LATENCY)]),
        rows.clone(),
        &schema,
    );
    let ticks = left_ticks(&settled(&mut averaged));
    assert!(!ticks.is_empty());
    assert!(ticks.iter().all(|&t| t >= 900.0), "no zero: {ticks:?}");
    let mut summed = scenario(
        TimeSeriesSpec::new(UPDATED).y(vec![YChannel::field(BYTES)]),
        rows.clone(),
        &schema,
    );
    let ticks = left_ticks(&settled(&mut summed));
    assert!(ticks.contains(&0.0), "from zero: {ticks:?}");
    // A field no schema declares a measure keeps the zero it always had.
    let mut undeclared = schema.clone();
    undeclared.fields[5].field.facts = FieldFacts::default();
    let mut plain = scenario(
        TimeSeriesSpec::new(UPDATED).y(vec![YChannel::field(LATENCY)]),
        rows,
        &undeclared,
    );
    assert!(left_ticks(&settled(&mut plain)).contains(&0.0));
}

#[test]
fn a_bar_or_gauge_reaching_a_threshold_paints_its_level() {
    let rows = vec![
        (0, 300.0, 0.0, "north"),
        (1, 700.0, 0.0, "south"),
        (2, 1200.0, 0.0, "west"),
    ];
    let spec = BarSpec::new(REGION).y(vec![AggregateValue::of(LATENCY, "average")]);
    let mut s = scenario(spec, rows.clone(), &convoys());
    let f = settled(&mut s);
    let paints: Vec<(String, Paint)> = (f.bars.iter().zip(&f.labels))
        .map(|(b, (band, _))| (band.clone(), b.paint))
        .collect();
    assert_eq!(
        paints,
        [
            ("north".to_owned(), Paint::Series(0)),
            ("south".to_owned(), Paint::Level(Level::Warn)),
            ("west".to_owned(), Paint::Level(Level::Critical)),
        ]
    );
    let gauge = GaugeSpec::new(vec![AggregateValue::of(LATENCY, "maximum")]);
    let mut s = scenario(gauge, rows, &convoys());
    let f = settled(&mut s);
    assert_eq!(f.arcs.len(), 1);
    assert_eq!(f.arcs[0].paint, Paint::Level(Level::Critical));
}

/// Where a frame's single line breaks, by minute.
fn breaks(f: &ChartFrame, rows: &[Reading]) -> Vec<i64> {
    (f.points.iter().zip(rows))
        .filter(|(p, _)| p.gap)
        .map(|(_, r)| r.0)
        .collect()
}

#[test]
fn a_declared_interval_breaks_lines_past_twice_it_and_an_irregular_field_never() {
    let rows: Vec<Reading> = [0, 3, 6, 9, 10]
        .iter()
        .map(|&m| (m, 1.0 + m as f64, 0.0, "north"))
        .collect();
    let spec = || TimeSeriesSpec::new(UPDATED).y(vec![YChannel::field(LATENCY)]);
    // Undeclared, the median spacing (three minutes) holds: no breaks.
    let mut s = scenario(spec(), rows.clone(), &convoys());
    assert_eq!(breaks(&settled(&mut s), &rows), Vec::<i64>::new());
    // Declared every minute, three is past twice it.
    let mut minutely = convoys();
    minutely.fields[4].field.facts.interval = Some(Step::Millis(60_000));
    let mut s = scenario(spec(), rows.clone(), &minutely);
    assert_eq!(breaks(&settled(&mut s), &rows), [3, 6, 9]);
    // Irregular, a long silence is no break either.
    let rows: Vec<Reading> = [0, 1, 2, 3, 30]
        .iter()
        .map(|&m| (m, 1.0, 0.0, "north"))
        .collect();
    let mut s = scenario(spec(), rows.clone(), &convoys());
    assert_eq!(
        breaks(&settled(&mut s), &rows),
        [30],
        "undeclared, it breaks"
    );
    let mut irregular = convoys();
    irregular.fields[4].field.facts.irregular = true;
    let mut s = scenario(spec(), rows.clone(), &irregular);
    assert_eq!(breaks(&settled(&mut s), &rows), Vec::<i64>::new());
}

#[test]
fn a_bucketed_series_over_a_field_declaring_an_interval_keeps_its_line_whole() {
    // Rows every minute, in five-minute buckets, over a field declaring
    // fifteen seconds: buckets five minutes apart are no gap.
    let rows: Vec<Reading> = (0..30).map(|m| (m, 1.0 + m as f64, 0.0, "north")).collect();
    let mut quarter = convoys();
    quarter.fields[4].field.facts.interval = Some(Step::Millis(15_000));
    // Keyed by nothing, so no series is inferred.
    quarter.primary_key.clear();
    let spec = TimeSeriesSpec::new(UPDATED)
        .bucket(binnacle_core::Bucket::interval("PT5M", "UTC"))
        .y(vec![YChannel::new(AggregateValue::of(LATENCY, "average"))]);
    let mut s = scenario(spec, rows, &quarter);
    let f = settled(&mut s);
    assert!(f.points.len() >= 6, "{} buckets", f.points.len());
    assert!(f.points.iter().all(|p| !p.gap));
}

#[test]
fn a_monthly_interval_counts_its_shortest_month_so_a_long_month_is_no_gap() {
    // Rows 31 days apart, then 60: past twice 28 days only the second.
    let day = 1440;
    let rows: Vec<Reading> = [0, 31, 62, 122]
        .iter()
        .map(|&d| (d * day, 1.0 + d as f64, 0.0, "north"))
        .collect();
    let mut monthly = convoys();
    monthly.fields[4].field.facts.interval = Some(Step::Months(1));
    let spec = TimeSeriesSpec::new(UPDATED).y(vec![YChannel::field(LATENCY)]);
    let mut s = scenario(spec, rows.clone(), &monthly);
    assert_eq!(breaks(&settled(&mut s), &rows), [122 * day]);
}

#[test]
fn auto_detail_draws_rows_where_the_source_cannot_answer_pixel_wide_buckets() {
    let (schema, support) = (convoys(), answered());
    let detail = |field: Key, detail: Detail| {
        let spec = TimeSeriesSpec::new(UPDATED)
            .y(vec![YChannel::field(field)])
            .detail(detail);
        match check(&spec.into(), &schema, &support).applied {
            ChartSpec::TimeSeries(ts) => ts.detail,
            _ => panic!(),
        }
    };
    assert_eq!(detail(LATENCY, Detail::Auto), Detail::Auto, "M4 answered");
    assert_eq!(
        detail(BYTES, Detail::Auto),
        Detail::Rows,
        "only sums of bytes"
    );
    assert_eq!(
        detail(BYTES, Detail::Buckets),
        Detail::Buckets,
        "a pin is kept"
    );
}

#[test]
fn a_timeline_naming_its_start_keeps_it_and_pairs_only_its_own_end() {
    let timeline = fill(
        StateTimelineSpec::new(ID, STATE).time(UPDATED).into(),
        &convoys(),
    );
    let ChartSpec::StateTimeline(timeline) = timeline else {
        panic!()
    };
    assert_eq!(timeline.time, Some(UPDATED), "not the since field");
    assert_eq!(timeline.end, None, "finished pairs with since");
}

#[test]
fn a_timeline_over_a_table_keyed_by_time_too_has_its_entity_for_rows() {
    let mut long = convoys();
    long.primary_key = vec![UPDATED, ID];
    let timeline = (suggest(&long, &answered()).into_iter())
        .find_map(|s| match s.spec {
            ChartSpec::StateTimeline(st) => Some(st),
            _ => None,
        })
        .expect("a timeline");
    assert_eq!(timeline.row, ID);
    // Keyed by time alone, there is no entity: no timeline.
    long.primary_key = vec![UPDATED];
    let timelines = (suggest(&long, &answered()).iter())
        .filter(|s| matches!(s.spec, ChartSpec::StateTimeline(_)))
        .count();
    assert_eq!(timelines, 0);
}

#[test]
fn a_flat_series_on_an_axis_that_spans_its_values_still_has_a_range() {
    let mut schema = convoys();
    schema.fields[5].field.unit = None;
    let rows: Vec<Reading> = (0..10).map(|m| (m, 1000.0, 0.0, "north")).collect();
    let spec = TimeSeriesSpec::new(UPDATED).y(vec![YChannel::field(LATENCY)]);
    let mut s = scenario(spec, rows, &schema);
    let f = settled(&mut s);
    let ticks = left_ticks(&f);
    assert!(ticks.len() >= 2, "{ticks:?}");
    assert!(ticks.iter().all(|&t| t >= 1000.0), "no zero: {ticks:?}");
    let ys: Vec<f32> = f.points.iter().map(|p| p.y).collect();
    assert_eq!(ys.len(), 10);
    assert!(
        ys.iter()
            .all(|&y| y >= f.plot.y && y <= f.plot.y + f.plot.height)
    );
}

#[test]
fn a_timeline_over_a_composite_key_takes_its_first_field_for_rows() {
    let mut composite = convoys();
    composite.primary_key = vec![REGION, ID];
    let timeline = (suggest(&composite, &answered()).into_iter())
        .find(|s| matches!(s.spec, ChartSpec::StateTimeline(_)))
        .expect("a timeline");
    let ChartSpec::StateTimeline(st) = timeline.spec else {
        panic!()
    };
    assert_eq!(st.row, REGION);
    assert_eq!(timeline.reason, "each Region's State over time, from Since");
}

#[test]
fn a_second_unit_with_nothing_to_place_draws_no_axis_yet() {
    // Bytes, in a second unit, are never numbers here.
    let rows: Vec<Reading> = (0..10)
        .map(|m| (m, 400.0 + m as f64, f64::NAN, "north"))
        .collect();
    let spec =
        TimeSeriesSpec::new(UPDATED).y(vec![YChannel::field(LATENCY), YChannel::field(BYTES)]);
    let mut s = scenario(spec, rows, &convoys());
    let f = settled(&mut s);
    let right = (f.texts.iter())
        .filter(|t| t.x >= f.plot.x + f.plot.width)
        .count();
    assert_eq!(right, 0, "no right axis: {:?}", f.texts);
    assert!(!left_ticks(&f).is_empty() || f.texts.iter().any(|t| t.x < f.plot.x));
}
