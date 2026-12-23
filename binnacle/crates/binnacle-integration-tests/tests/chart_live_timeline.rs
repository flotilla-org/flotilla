//! End to end: a state timeline over a fake `convoys` Described Table, its
//! past from a fake `convoys.log` read once on open, then following the
//! upserts and deletes that stream in.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use binnacle_chart::{
    Chart, ChartField, History, StateTimelineSpec, Surface, TextStyle, TimeWindow,
};
use binnacle_core::{Axis, ChangeNotice};
use binnacle_described::{DescribedSource, Field, Received, Schema, Scope, Wire};
use binnacle_described_http::{Blocking, Endpoint, Event, Options};
use binnacle_format::Timestamp;
use binnacle_testkit::chart::{ChartSource, frame_with_history};
use binnacle_testkit::fake_tables::{FakeTable, FakeTables, ORDERED, Step};
use serde_json::json;

/// Gives `source` what `transport` brings for up to `wait`, opening each
/// watch it asks for, and the notices that follow to `notice`.
fn pump(
    source: &mut DescribedSource,
    transport: &Blocking,
    wait: Duration,
    mut notice: impl FnMut(Axis, ChangeNotice),
) {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(request) = source.poll_request() {
            transport.open(request);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let received = match transport.recv_timeout(left) {
            Some(Event::Message(message)) => source.receive(message),
            Some(Event::Ended) => source.ended(),
            Some(_) => continue,
            None => return,
        };
        if let Received::Applied(notices) = received {
            for (axis, n) in notices {
                notice(axis, n);
            }
        }
    }
}

fn field(properties: serde_json::Value) -> Field {
    let serde_json::Value::Object(properties) = properties else {
        unreachable!()
    };
    Field::from_properties(properties).expect("a name and a type")
}

/// 10:00 on 2026-01-01, UTC, plus `m` minutes, as RFC 3339.
fn time(m: i64) -> String {
    format!("2026-01-01T{:02}:{:02}:00Z", 10 + m / 60, m % 60)
}

fn at(m: i64) -> Timestamp {
    Timestamp::from_unix_millis((20_454 * 1440 + 600 + m) * 60_000)
}

fn convoy(name: &str, phase: &str, since: i64) -> BTreeMap<String, Wire> {
    let mut row = BTreeMap::new();
    row.insert("name".to_owned(), Wire::Text(name.into()));
    row.insert("phase".to_owned(), Wire::Text(phase.into()));
    row.insert("phase_since".to_owned(), Wire::Text(time(since)));
    row
}

fn change(convoy: &str, from: &str, to: &str, m: i64) -> BTreeMap<String, Wire> {
    let mut row = BTreeMap::new();
    row.insert("convoy".to_owned(), Wire::Text(convoy.into()));
    row.insert("from".to_owned(), Wire::Text(from.into()));
    row.insert("to".to_owned(), Wire::Text(to.into()));
    row.insert("at".to_owned(), Wire::Text(time(m)));
    row
}

fn convoys() -> FakeTable {
    let schema = Schema {
        fields: vec![
            field(
                json!({"name": "name", "type": "string", "title": "Name", "roles": ["key"], "sortable": true, "whereOperators": ORDERED}),
            ),
            field(
                json!({"name": "phase", "type": "string", "title": "Phase", "roles": ["state"],
                "categories": [
                    {"value": "running", "level": "ok"},
                    {"value": "failed", "level": "critical"},
                    {"value": "idle"}
                ], "whereOperators": ORDERED}),
            ),
            field(
                json!({"name": "phase_since", "type": "datetime", "title": "Since", "roles": ["since"], "sortable": true, "whereOperators": ORDERED}),
            ),
        ],
        primary_key: vec!["name".into()],
        foreign_keys: Vec::new(),
        subject: None,
        about: Vec::new(),
        facets: Vec::new(),
    };
    FakeTable::new("convoys", schema).with_rows(vec![
        convoy("alpha", "running", 20),
        convoy("bravo", "idle", 30),
    ])
}

fn convoys_log() -> FakeTable {
    let schema = Schema {
        fields: vec![
            field(
                json!({"name": "convoy", "type": "string", "title": "Convoy", "sortable": true, "whereOperators": ORDERED}),
            ),
            field(
                json!({"name": "from", "type": "string", "roles": ["transition-from"], "whereOperators": ORDERED}),
            ),
            field(
                json!({"name": "to", "type": "string", "roles": ["transition-to"], "whereOperators": ORDERED}),
            ),
            field(
                json!({"name": "at", "type": "datetime", "roles": ["time"], "sortable": true, "whereOperators": ORDERED}),
            ),
        ],
        primary_key: vec!["convoy".into(), "at".into()],
        foreign_keys: Vec::new(),
        subject: None,
        about: Vec::new(),
        facets: Vec::new(),
    };
    FakeTable::new("convoys.log", schema).with_rows(vec![
        change("alpha", "idle", "running", 5),
        change("alpha", "running", "failed", 15),
        change("alpha", "failed", "running", 20),
        change("bravo", "running", "idle", 30),
        // Before the window: not read.
        change("bravo", "idle", "running", -90),
    ])
}

fn synced(name: &str, transport: &Blocking) -> DescribedSource {
    let mut source = DescribedSource::new(name, Scope::new("flotilla"));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !source.status().synced || source.has_request() {
        assert!(Instant::now() < deadline, "{name} synced in time");
        pump(&mut source, transport, Duration::from_millis(50), |_, _| {});
    }
    source
}

/// Each band's label and its runs as (start, end) minutes past 10:00.
type Drawn = BTreeMap<String, Vec<(i64, Option<i64>)>>;

fn drawn(
    chart: &mut Chart,
    source: &mut DescribedSource,
    log: &mut DescribedSource,
    log_transport: &Blocking,
) -> Drawn {
    let surface = Surface::new(60.0, 6.0);
    let minute = |t: Timestamp| (t.unix_millis() - at(0).unix_millis()) / 60_000;
    for _ in 0..3 {
        frame_with_history(
            chart,
            source,
            Some(log as &mut dyn ChartSource),
            surface,
            &mut Vec::new(),
        );
        // The history view's rows, as its watch brings them.
        let mut notices = Vec::new();
        pump(log, log_transport, Duration::from_millis(50), |axis, n| {
            notices.push((axis, n));
        });
        for (axis, n) in notices {
            if axis == Axis::Rows {
                chart.history_notice(n);
            }
        }
    }
    let s = frame_with_history(
        chart,
        source,
        Some(log as &mut dyn ChartSource),
        surface,
        &mut Vec::new(),
    );
    let mut out = Drawn::new();
    for label in s.texts.iter().filter(|t| t.style == TextStyle::Label) {
        let runs = (s.runs.iter())
            .filter(|r| (r.rect.y - label.y).abs() < 1e-3)
            .map(|r| (minute(r.start), r.end.map(minute)))
            .collect();
        out.insert(label.text.clone(), runs);
    }
    out
}

#[test]
fn a_timeline_over_fake_convoys_reads_its_log_once_then_follows_the_watch() {
    let fake = FakeTables::new()
        .table(convoys())
        .table(convoys_log())
        .start()
        .unwrap();
    let options = || Options::new(Endpoint::Tcp(fake.url().unwrap()));
    let (transport, log_transport) = (
        Blocking::new(options()).unwrap(),
        Blocking::new(options()).unwrap(),
    );
    let mut source = synced("convoys", &transport);
    let mut log = synced("convoys.log", &log_transport);
    let key = |s: &DescribedSource, name: &str| s.column_key(name).unwrap();
    let (name, phase, since) = (
        key(&source, "name"),
        key(&source, "phase"),
        key(&source, "phase_since"),
    );
    let spec = StateTimelineSpec::new(name, phase)
        .time(since)
        .window(TimeWindow::last("PT1H").unwrap());
    let mut chart = Chart::new(spec);
    let mut state = ChartField::new("Phase");
    let schema = source.schema().unwrap();
    state.facts = (schema.fields.iter())
        .find(|f| f.name == "phase")
        .unwrap()
        .facts();
    chart.set_field(phase, state);
    let history =
        History::new(key(&log, "convoy"), key(&log, "to"), key(&log, "at")).from(key(&log, "from"));
    chart.set_history(Some(history));
    chart.set_now(at(59));
    let before = drawn(&mut chart, &mut source, &mut log, &log_transport);
    // The window is 10:00 to 11:00: alpha's past from its log, bravo's
    // from the change at 10:30, each current run from its since.
    let want: Drawn = [
        (
            "alpha".to_owned(),
            vec![(0, Some(5)), (5, Some(15)), (15, Some(20)), (20, None)],
        ),
        ("bravo".to_owned(), vec![(0, Some(30)), (30, None)]),
    ]
    .into_iter()
    .collect();
    assert_eq!(before, want);
    // Live: bravo starts running at 11:01 and charlie arrives. The runs
    // that ended inside the window stay.
    chart.set_now(at(62));
    fake.push(Step::Upsert {
        table: "convoys".into(),
        row: convoy("bravo", "running", 61),
    });
    fake.push(Step::Upsert {
        table: "convoys".into(),
        row: convoy("charlie", "failed", 40),
    });
    let want: Drawn = [
        (
            "alpha".to_owned(),
            vec![(0, Some(5)), (5, Some(15)), (15, Some(20)), (20, None)],
        ),
        (
            "bravo".to_owned(),
            vec![(0, Some(30)), (30, Some(61)), (61, None)],
        ),
        ("charlie".to_owned(), vec![(40, None)]),
    ]
    .into_iter()
    .collect();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut after = Drawn::new();
    while after != want && Instant::now() < deadline {
        pump(
            &mut source,
            &transport,
            Duration::from_millis(50),
            |axis, n| {
                chart.notice(axis, n);
            },
        );
        after = drawn(&mut chart, &mut source, &mut log, &log_transport);
    }
    assert_eq!(after, want);
}
