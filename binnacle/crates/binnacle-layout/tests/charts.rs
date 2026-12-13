//! Charts in the Layout: a Chart Spec by column IDs, lossless through
//! JSON and CBOR; opened by Keys, a partial one filled from the schema,
//! a stale field unavailable or not applied; saved with every channel it
//! was given and reopened as itself; and opened alone, linked to a Grid's
//! filter or standalone.

mod support;

use binnacle_chart::{
    BarSpec, Chart, ChartEffect, ChartField, ChartSchema, ChartSpec as KeySpec, ColorChoice,
    Colors, FieldKind, FieldSupport, GroupingSupport, SchemaField, StateTimelineSpec, Surface,
    TimeWindow,
};
use binnacle_core::{Aggregate, AggregateValue, BucketKind, Condition, Key, Value};
use binnacle_format::Role;
use binnacle_format::facts::{CategoryFacts, DefaultAggregate, FieldFacts};
use binnacle_format::palette::{Color, Level, Rgb};
use binnacle_layout::chart::{ChartSpec, Unresolved};
use binnacle_layout::{IdTable, Layout};
use hegel::TestCase;

const ID: Key = Key(0);
const STAGE: Key = Key(1);
const SINCE: Key = Key(2);
const FINISHED: Key = Key(3);
const UPDATED: Key = Key(4);
const LATENCY: Key = Key(5);

fn field(key: Key, name: &str, kind: FieldKind, roles: &[Role]) -> SchemaField {
    SchemaField {
        key,
        name: name.into(),
        field: ChartField {
            title: name.into(),
            role: roles.first().copied().unwrap_or_default(),
            ..ChartField::default()
        },
        kind,
        roles: roles.to_vec(),
    }
}

/// Jobs: a key, a stage of three, when the stage began and when the run finished,
/// when the row last changed, and an averaged latency.
fn jobs() -> ChartSchema {
    let mut finished = field(FINISHED, "finished", FieldKind::Time, &[Role::End]);
    finished.field.facts.start = Some("since".into());
    let mut latency = field(LATENCY, "latency", FieldKind::Number, &[]);
    let mut facts = FieldFacts::default();
    facts.aggregate = Some(DefaultAggregate {
        name: "average".into(),
        params: Vec::new(),
    });
    latency.field.facts = facts;
    let mut stage = field(STAGE, "stage", FieldKind::Text, &[Role::State]);
    stage.field.facts.categories = (["build", "test", "done"].iter())
        .map(|v| CategoryFacts {
            value: (*v).into(),
            level: None,
            color: None,
        })
        .collect();
    ChartSchema {
        fields: vec![
            field(ID, "id", FieldKind::Text, &[]),
            stage,
            field(SINCE, "since", FieldKind::Time, &[Role::Since]),
            finished,
            field(UPDATED, "updated", FieldKind::Time, &[Role::Time]),
            latency,
        ],
        primary_key: vec![ID],
    }
}

/// What a grouping source answers over jobs.
fn answered() -> GroupingSupport {
    let mut support = GroupingSupport::default();
    let groups = FieldSupport {
        group: true,
        pivot: true,
        ..FieldSupport::default()
    };
    support.fields.insert(STAGE, groups.clone());
    support.fields.insert(ID, groups);
    support.fields.insert(
        LATENCY,
        FieldSupport {
            aggregates: vec![Aggregate::new("average")],
            ..FieldSupport::default()
        },
    );
    support.fields.insert(
        UPDATED,
        FieldSupport {
            group: true,
            buckets: vec![BucketKind::interval()],
            ..FieldSupport::default()
        },
    );
    support
}

/// Each of the jobs' columns by its ID, the field name.
fn ids() -> IdTable<String, String> {
    let names = ["id", "stage", "since", "finished", "updated", "latency"];
    IdTable::new(
        [],
        (names.iter().enumerate()).map(|(i, n)| (n.to_string(), Key(i as u64))),
    )
}

fn open(json: &str) -> Result<KeySpec, Vec<Unresolved<String>>> {
    let doc = ChartSpec::<String>::from_json(json.as_bytes()).expect("reads");
    doc.open(&ids(), &jobs(), &answered()).map(|o| {
        assert_eq!(o.not_applied, [], "{json}");
        o.spec
    })
}

fn unresolved(channel: &'static str, field: Option<&str>) -> Unresolved<String> {
    Unresolved {
        channel,
        field: field.map(String::from),
    }
}

#[hegel::test(test_cases = 300)]
fn a_chart_spec_round_trips_through_json_and_cbor(tc: TestCase) {
    let id = tc
        .draw(hegel::generators::booleans())
        .then(|| "c".to_owned());
    let spec = support::chart_spec(&tc, id);
    let json = spec.to_json();
    assert_eq!(ChartSpec::<String>::from_json(&json).unwrap(), spec);
    let mut cbor = Vec::new();
    ciborium::into_writer(&spec, &mut cbor).unwrap();
    let back: ChartSpec<String> = ciborium::from_reader(cbor.as_slice()).unwrap();
    assert_eq!(back, spec);
}

#[hegel::test(test_cases = 300)]
fn a_saved_chart_opens_as_the_chart_it_was(tc: TestCase) {
    // As a host reads one: through JSON, which writes -0 as 0.
    let doc = support::chart_spec(&tc, None);
    let doc = ChartSpec::<String>::from_json(&doc.to_json()).unwrap();
    let known: IdTable<String, String> = IdTable::new(
        [],
        (support::POOL.iter().enumerate()).map(|(i, n)| (n.to_string(), Key(i as u64))),
    );
    let (schema, support) = (ChartSchema::default(), GroupingSupport::default());
    let Ok(opened) = doc.open(&known, &schema, &support) else {
        return;
    };
    let saved = ChartSpec::from_spec(Some("c".into()), &opened.spec, &known).unwrap();
    let read = ChartSpec::<String>::from_json(&saved.to_json()).unwrap();
    assert_eq!(read, saved);
    let reopened = read.open(&known, &schema, &support).expect("reopens");
    assert_eq!(reopened.not_applied, []);
    assert_eq!(reopened.spec, opened.spec);
}

#[test]
fn each_type_reads_with_its_channels_and_options() {
    let x = |json: &str| open(json).unwrap();
    assert_eq!(
        x(
            r##"{"type":"bar","x":{"field":"stage"},"y":[{"field":"latency","aggregate":"average"}],"series":{"field":"id"},"options":{"colors":{"done":"#00AA00","failed":{"light":"#CC0000","dark":"#FF6666"},"idle":"neutral","build":3}}}"##
        ),
        KeySpec::Bar({
            let mut bar = BarSpec::new(STAGE)
                .y(vec![AggregateValue::of(LATENCY, "average")])
                .series(ID);
            bar.colors = Colors::default()
                .with("done", ColorChoice::Color(Color::both(Rgb(0, 0xAA, 0))))
                .with(
                    "failed",
                    ColorChoice::Color(Color {
                        light: Rgb(0xCC, 0, 0),
                        dark: Rgb(0xFF, 0x66, 0x66),
                    }),
                )
                .with("idle", ColorChoice::Level(Level::Neutral))
                .with("build", ColorChoice::Palette(3));
            bar
        })
    );
    let ts = x(
        r#"{"type":"time-series","x":{"field":"updated","bucket":{"name":"interval","params":["PT1M"]}},"y":[{"field":"latency","aggregate":"average","fill":"previous"}],"window":{"last":"PT6H"},"options":{"style":"area","stack":true,"detail":"buckets"}}"#,
    );
    let KeySpec::TimeSeries(ts) = ts else {
        panic!("{ts:?}")
    };
    assert_eq!((ts.x, ts.series), (UPDATED, None));
    assert_eq!(ts.bucket.unwrap().params, ["PT1M"]);
    assert_eq!(ts.y[0].fill, Some(binnacle_chart::Fill::Previous));
    assert_eq!(ts.window, TimeWindow::last("PT6H"));
    assert_eq!(
        (ts.style, ts.stack, ts.detail),
        (
            binnacle_chart::SeriesStyle::Area,
            true,
            binnacle_chart::Detail::Buckets
        )
    );
    let gauge = x(
        r#"{"type":"gauge","value":[{"field":"latency","aggregate":"average"}],"label":{"field":"stage"},"options":{"style":"bar-gauge","min":0,"max":2000.5}}"#,
    );
    let KeySpec::Gauge(g) = gauge else {
        panic!("{gauge:?}")
    };
    assert_eq!(
        (g.label, g.min, g.max),
        (Some(STAGE), Some(0.0), Some(2000.5))
    );
    assert_eq!(g.style, binnacle_chart::GaugeStyle::Bar);
    let h = x(r#"{"type":"histogram","value":{"field":"latency","bins":{"width":50}}}"#);
    let KeySpec::Histogram(h) = h else {
        panic!("{h:?}")
    };
    assert_eq!(
        (h.value, h.bins),
        (LATENCY, binnacle_chart::Bins::Width(50.0))
    );
    // Ten bins, unless it says.
    let ten = x(r#"{"type":"histogram","value":{"field":"latency"}}"#);
    let KeySpec::Histogram(ten) = ten else {
        panic!("{ten:?}")
    };
    assert_eq!(ten.bins, binnacle_chart::Bins::Count(10));
    let st = x(
        r#"{"type":"state-timeline","row":{"field":"id"},"state":{"field":"stage"},"time":{"field":"since"},"window":{"from":1000,"to":2000}}"#,
    );
    let KeySpec::StateTimeline(st) = st else {
        panic!("{st:?}")
    };
    assert_eq!(
        (st.row, st.state, st.time, st.end),
        (ID, STAGE, Some(SINCE), None)
    );
    assert_eq!(
        st.window,
        Some(TimeWindow::Range {
            from: binnacle_format::Timestamp::from_unix_millis(1000),
            to: binnacle_format::Timestamp::from_unix_millis(2000),
        })
    );
    let stat = x(
        r#"{"type":"stat","value":{"field":null,"aggregate":"count"},"filter":{"quick":null,"conditions":[{"id":"stage","kind":{"type":"OneOf","values":["failed"]},"not":false}]}}"#,
    );
    let KeySpec::Stat(stat) = stat else {
        panic!("{stat:?}")
    };
    assert_eq!(stat.value, AggregateValue::count());
    assert_eq!(
        stat.filter.conditions.conditions(),
        [Condition::one_of(STAGE, vec![Value::of(Some("failed"))])]
    );
}

#[test]
fn what_the_document_does_not_define_is_an_error() {
    for doc in [
        r#"{"type":"pie"}"#,
        r#"{"type":"bar","z":{"field":"stage"}}"#,
        r#"{"type":"bar","x":"stage"}"#,
        r#"{"type":"bar","x":{"field":"stage","bucket":{"name":"width"}}}"#,
        r#"{"type":"bar","options":{"orientation":"horizontal"}}"#,
        r#"{"type":"bar","options":{"style":"line"}}"#,
        r#"{"type":"bar","options":{"colors":{"done":"green"}}}"#,
        r#"{"type":"bar","options":{"colors":{"done":6}}}"#,
        r##"{"type":"bar","options":{"colors":{"done":{"light":"#000000"}}}}"##,
        r#"{"type":"time-series","window":{"last":"six hours"}}"#,
        r#"{"type":"time-series","window":{"last":"PT6H","from":0}}"#,
        r#"{"type":"time-series","window":{"from":10,"to":10}}"#,
        r#"{"type":"state-timeline","window":{"from":10,"to":5}}"#,
        r#"{"type":"gauge","options":{"style":"bar"}}"#,
        r#"{"type":"histogram","value":{"field":"latency","bins":{"width":5,"count":3}}}"#,
        r#"{"x":{"field":"stage"}}"#,
    ] {
        assert!(
            ChartSpec::<String>::from_json(doc.as_bytes()).is_err(),
            "{doc}"
        );
    }
}

#[test]
fn a_layouts_charts_each_have_an_id_and_no_two_the_same() {
    let read = |charts: &str| {
        let doc = format!(r#"{{"version":3,"charts":{charts}}}"#);
        Layout::<String, String>::from_json(doc.as_bytes())
    };
    let ok = read(r#"[{"type":"bar","id":"a"},{"type":"stat","id":"b"}]"#).unwrap();
    let ids: Vec<_> = ok
        .charts
        .unwrap()
        .iter()
        .map(|c| c.id().unwrap().to_owned())
        .collect();
    assert_eq!(ids, ["a", "b"]);
    assert!(read(r#"[{"type":"bar"}]"#).is_err());
    assert!(read(r#"[{"type":"bar","id":"a"},{"type":"stat","id":"a"}]"#).is_err());
    // A spec alone needs none.
    assert!(ChartSpec::<String>::from_json(br#"{"type":"bar"}"#).is_ok());
}

#[test]
fn a_partial_spec_takes_its_required_channels_from_the_best_suggestion_of_its_type() {
    // A bar of the stages' counts is the one the jobs suggest.
    let bar = open(r#"{"type":"bar"}"#).unwrap();
    let KeySpec::Bar(b) = &bar else {
        panic!("{bar:?}")
    };
    assert_eq!(b.x, STAGE);
    // What the spec names stays as named, its value lists too.
    let named = open(r#"{"type":"bar","y":[{"field":"latency","aggregate":"average"}]}"#).unwrap();
    let KeySpec::Bar(n) = &named else {
        panic!("{named:?}")
    };
    assert_eq!(
        (n.x, &n.y[..]),
        (STAGE, &[AggregateValue::of(LATENCY, "average")][..])
    );
    // A timeline's entity and state, and nothing else, come from it.
    let st = open(r#"{"type":"state-timeline"}"#).unwrap();
    let KeySpec::StateTimeline(st) = &st else {
        panic!("{st:?}")
    };
    assert_eq!((st.row, st.state, st.time, st.end), (ID, STAGE, None, None));
    // Only from a suggestion that agrees with what the spec names: none
    // has the stages as its entities.
    assert_eq!(
        open(r#"{"type":"state-timeline","row":{"field":"stage"}}"#),
        Err(vec![unresolved("state", None)])
    );
    // A time series's measures too, where it names none.
    let ts = open(r#"{"type":"time-series"}"#).unwrap();
    let KeySpec::TimeSeries(ts) = &ts else {
        panic!("{ts:?}")
    };
    assert_eq!(ts.x, UPDATED);
    assert_eq!(
        (ts.y.iter().map(|y| &y.value)).collect::<Vec<_>>(),
        [&AggregateValue::of(LATENCY, "average")]
    );
    // No suggestion of its type: the channel is unavailable.
    assert_eq!(
        open(r#"{"type":"histogram"}"#),
        Err(vec![unresolved("value", None)])
    );
}

#[test]
fn a_stale_required_field_makes_the_chart_unavailable_and_an_optional_one_is_not_applied() {
    let doc = |json: &str| ChartSpec::<String>::from_json(json.as_bytes()).unwrap();
    let opened = |json: &str| doc(json).open(&ids(), &jobs(), &answered());
    assert_eq!(
        opened(r#"{"type":"bar","x":{"field":"cpu"},"series":{"field":"host"}}"#),
        Err(vec![unresolved("x", Some("cpu"))])
    );
    // A stale field is not filled from a suggestion.
    assert_eq!(
        opened(r#"{"type":"state-timeline","row":{"field":"vessel"},"state":{"field":"phase"}}"#),
        Err(vec![
            unresolved("row", Some("vessel")),
            unresolved("state", Some("phase"))
        ])
    );
    assert_eq!(
        opened(
            r#"{"type":"bar","x":{"field":"stage"},"y":[{"field":"cpu","aggregate":"average"}]}"#
        ),
        Err(vec![unresolved("y", Some("cpu"))])
    );
    let o = opened(
        r#"{"type":"bar","x":{"field":"stage"},"y":[{"field":"cpu","aggregate":"average"},{"field":null,"aggregate":"count"}],"series":{"field":"host"},"filter":{"quick":null,"conditions":[{"id":"zone","kind":{"type":"OneOf","values":["a"]},"not":false}]}}"#,
    )
    .unwrap();
    assert_eq!(
        o.not_applied,
        [
            unresolved("y", Some("cpu")),
            unresolved("series", Some("host")),
            unresolved("filter", Some("zone")),
        ]
    );
    assert_eq!(o.spec, KeySpec::Bar(BarSpec::new(STAGE)));
}

/// A chart opened from `spec`, given the jobs' schema, and the View Spec
/// it last asked for.
fn opened_chart(spec: KeySpec, linked: Option<Vec<Condition>>) -> (Chart, Vec<Condition>) {
    let mut chart = Chart::new(spec);
    if let Some(linked) = linked {
        chart.set_linked_filter(linked);
    }
    chart.set_schema(&jobs(), &answered());
    chart.set_now(binnacle_format::Timestamp::from_unix_millis(7_200_000));
    let _ = chart.begin_frame(Surface::new(400.0, 200.0));
    let mut asked = None;
    while let Some(effect) = chart.poll_effect() {
        if let ChartEffect::ViewRequested(spec) = effect {
            asked = Some(spec);
        }
    }
    let rows = asked.expect("asks for a view").rows.filter;
    (chart, rows.conditions.conditions().to_vec())
}

#[test]
fn a_chart_opens_from_a_spec_alone_standalone_or_following_a_grids_filter() {
    let spec = open(
        r#"{"type":"time-series","x":{"field":"updated","bucket":{"name":"interval","params":["PT1M"]}},"y":[{"field":"latency","aggregate":"average"}],"window":{"from":0,"to":3600000},"filter":{"quick":null,"conditions":[{"id":"stage","kind":{"type":"OneOf","values":["build"]},"not":false}]}}"#,
    )
    .unwrap();
    let own = Condition::one_of(STAGE, vec![Value::of(Some("build"))]);
    let window = |c: &Condition| c.key == UPDATED;
    // Standalone: its own filter AND its window.
    let (_, rows) = opened_chart(spec.clone(), None);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0], own);
    assert!(window(&rows[1]), "{rows:?}");
    // Linked: the Grid's filter too.
    let grid = Condition::one_of(ID, vec![Value::of(Some("j1"))]);
    let (_, rows) = opened_chart(spec, Some(vec![grid.clone()]));
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[..2], [grid, own]);
    assert!(window(&rows[2]), "{rows:?}");
}

#[test]
fn saving_writes_the_inferred_channels_back_so_the_reloaded_chart_keeps_its_meaning() {
    let spec = open(r#"{"type":"state-timeline","row":{"field":"id"},"state":{"field":"stage"}}"#)
        .unwrap();
    let (chart, _) = opened_chart(spec, None);
    let saved = ChartSpec::from_spec(Some("jobs".into()), chart.spec(), &ids()).unwrap();
    assert_eq!(
        String::from_utf8(saved.to_json()).unwrap(),
        r#"{"type":"state-timeline","id":"jobs","time":{"field":"since"},"row":{"field":"id"},"state":{"field":"stage"},"end":{"field":"finished"}}"#
    );
    // Reloaded with no schema to infer from, it means the same.
    let reloaded = ChartSpec::<String>::from_json(&saved.to_json()).unwrap();
    let opened = reloaded
        .open(&ids(), &ChartSchema::default(), &GroupingSupport::default())
        .unwrap();
    assert_eq!(&opened.spec, chart.spec());
    assert_eq!(
        opened.spec,
        KeySpec::StateTimeline(StateTimelineSpec::new(ID, STAGE).time(SINCE).end(FINISHED))
    );
    // A partial bar saves the channels its suggestion gave.
    let (bar, _) = opened_chart(open(r#"{"type":"bar"}"#).unwrap(), None);
    let saved = ChartSpec::from_spec(None, bar.spec(), &ids()).unwrap();
    assert_eq!(
        String::from_utf8(saved.to_json()).unwrap(),
        r#"{"type":"bar","x":{"field":"stage"},"y":[{"field":null,"aggregate":"count"}]}"#
    );
}

#[test]
fn the_live_window_is_saved_only_by_a_users_save() {
    let spec = open(
        r#"{"type":"time-series","x":{"field":"updated","bucket":{"name":"interval","params":["PT1M"]}},"window":{"last":"PT1H"}}"#,
    )
    .unwrap();
    let (mut chart, _) = opened_chart(spec, None);
    chart.pause();
    let paused = chart.time_window().expect("a window");
    assert!(!paused.live());
    // The spec keeps its default; a user's save writes the window shown.
    let window = |spec: &KeySpec| match spec {
        KeySpec::TimeSeries(ts) => ts.window,
        _ => None,
    };
    assert_eq!(window(chart.spec()), TimeWindow::last("PT1H"));
    assert_eq!(window(&chart.save()), Some(paused));
    let saved = ChartSpec::from_spec(None, &chart.save(), &ids()).unwrap();
    let reopened = saved.open(&ids(), &jobs(), &answered()).unwrap();
    assert_eq!(window(&reopened.spec), Some(paused));
}

#[test]
fn a_layout_read_from_a_grid_keeps_the_charts_it_was_restored_with() {
    let restored = Layout::<String, String>::from_json(
        br#"{"version":3,"charts":[{"type":"bar","id":"a","x":{"field":"stage"}}]}"#,
    )
    .unwrap();
    let read = Layout::<String, String>::default().keeping(&restored, &ids());
    assert_eq!(read.charts, restored.charts);
    let own = Layout {
        charts: Some(vec![]),
        ..Layout::default()
    };
    assert_eq!(own.keeping(&restored, &ids()).charts, Some(vec![]));
}

#[test]
fn a_colour_entry_of_no_shape_says_what_a_colour_is() {
    let err = ChartSpec::<String>::from_json(br#"{"type":"bar","options":{"colors":{"a":-1}}}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("a palette index from 0 to 5"), "{err}");
}
