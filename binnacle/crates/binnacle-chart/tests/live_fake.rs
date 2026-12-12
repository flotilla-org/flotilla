//! End to end: a bar chart of counts by phase over a Described Table behind
//! the fake table server follows upserts and deletes as they stream in.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use binnacle_chart::{BarSpec, Chart, StatSpec, Surface, TextStyle};
use binnacle_core::AggregateValue;
use binnacle_described::{DescribedSource, ROW_CAP, Received, Scope, Wire};
use binnacle_described_http::{Blocking, Endpoint, Event, Options};
use binnacle_testkit::chart::frame;
use binnacle_testkit::fake_tables::{FakeTables, Step};

/// Gives the source what the transport brings for up to `wait`, opening
/// each watch it asks for, and the chart the notices that follow.
fn pump(
    source: &mut DescribedSource,
    chart: Option<&mut Chart>,
    transport: &Blocking,
    wait: Duration,
) {
    let mut chart = chart;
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
        if let (Received::Applied(notices), Some(chart)) = (received, chart.as_deref_mut()) {
            for (axis, notice) in notices {
                chart.notice(axis, notice);
            }
        }
    }
}

/// The counts by phase the chart draws, its labels by the group paths.
fn counts(chart: &mut Chart, source: &mut DescribedSource) -> BTreeMap<String, f64> {
    let surface = Surface::new(60.0, 12.0).dots(1.0, 8.0);
    frame(chart, source, surface);
    let bars: Vec<_> = frame(chart, source, surface).bars.to_vec();
    (bars.iter())
        .map(|b| {
            let label = match source.path(b.key).and_then(|p| p.last().cloned()) {
                Some((_, binnacle_core::Value::Text(t))) => t,
                _ => "(null)".to_owned(),
            };
            (label, b.value.unwrap_or(f64::NAN))
        })
        .collect()
}

fn row(id: i64, phase: &str) -> BTreeMap<String, Wire> {
    let mut row = BTreeMap::new();
    row.insert("id".to_owned(), Wire::Int(id.into()));
    row.insert("phase".to_owned(), Wire::Text(phase.into()));
    row
}

#[test]
fn a_count_by_phase_follows_upserts_and_deletes_on_the_watch() {
    let fake = FakeTables::new().generate("jobs", 20).start().unwrap();
    let transport = Blocking::new(Options::new(Endpoint::Tcp(fake.url().unwrap()))).unwrap();
    let mut source = DescribedSource::new("jobs", Scope::new("flotilla"));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !source.status().synced || source.has_request() {
        assert!(Instant::now() < deadline, "synced in time");
        pump(&mut source, None, &transport, Duration::from_millis(50));
    }
    let phase = source.column_key("phase").unwrap();
    let mut chart = Chart::new(BarSpec::new(phase));
    let before = counts(&mut chart, &mut source);
    // Rows 0..20 cycle Running, Stalled, Done, Running, Pending; rows 3
    // (Running) and 14 (Pending) have no phase.
    let want = [
        ("(null)", 2.0),
        ("Done", 4.0),
        ("Pending", 3.0),
        ("Running", 7.0),
        ("Stalled", 4.0),
    ];
    let want: BTreeMap<String, f64> = want.iter().map(|&(k, v)| (k.to_owned(), v)).collect();
    assert_eq!(before, want);
    let surface = Surface::new(60.0, 12.0).dots(1.0, 8.0);
    let ticks: Vec<String> = (frame(&mut chart, &mut source, surface).texts.iter())
        .map(|t| t.text.clone())
        .collect();
    assert!(ticks.contains(&"(null)".to_owned()), "{ticks:?}");
    fake.push(Step::Upsert {
        table: "jobs".into(),
        row: row(100, "Failed"),
    });
    fake.push(Step::Upsert {
        table: "jobs".into(),
        row: row(1, "Done"),
    });
    for id in [4, 9, 19] {
        fake.push(Step::Delete {
            table: "jobs".into(),
            key: vec![Wire::Int(id.into())],
        });
    }
    // Every Pending row left, so its band went.
    let want = [
        ("(null)", 2.0),
        ("Done", 5.0),
        ("Failed", 1.0),
        ("Running", 7.0),
        ("Stalled", 3.0),
    ];
    let want: BTreeMap<String, f64> = want.iter().map(|&(k, v)| (k.to_owned(), v)).collect();
    let mut after = BTreeMap::new();
    while after != want && Instant::now() < deadline {
        pump(
            &mut source,
            Some(&mut chart),
            &transport,
            Duration::from_millis(50),
        );
        after = counts(&mut chart, &mut source);
    }
    assert_eq!(after, want);
}

#[test]
fn a_count_stat_shows_the_tables_live_count_past_the_rows_it_holds() {
    let fake = FakeTables::new()
        .generate("jobs", ROW_CAP as usize + 50)
        .start()
        .unwrap();
    let transport = Blocking::new(Options::new(Endpoint::Tcp(fake.url().unwrap()))).unwrap();
    let mut source = DescribedSource::new("jobs", Scope::new("flotilla"));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !source.status().synced || source.has_request() {
        assert!(Instant::now() < deadline, "synced in time");
        pump(&mut source, None, &transport, Duration::from_millis(50));
    }
    let mut chart = Chart::new(StatSpec::new(AggregateValue::count()));
    let surface = Surface::new(20.0, 4.0).dots(1.0, 8.0);
    let figure = |chart: &mut Chart, source: &mut DescribedSource| {
        frame(chart, source, surface);
        let texts = frame(chart, source, surface).texts.to_vec();
        (texts.into_iter())
            .find(|t| t.style == TextStyle::Value)
            .map(|t| t.text)
    };
    assert_eq!(source.status().count.map(|c| c.0), Some(ROW_CAP + 50));
    // The source holds its first ROW_CAP rows; the stat shows the Count.
    assert!(source.status().partial);
    assert_eq!(
        figure(&mut chart, &mut source).as_deref(),
        Some(&*(ROW_CAP + 50).to_string())
    );
    for id in [4, 9] {
        fake.push(Step::Delete {
            table: "jobs".into(),
            key: vec![Wire::Int(id.into())],
        });
    }
    let mut shown = None;
    while shown.as_deref() != Some(&*(ROW_CAP + 48).to_string()) && Instant::now() < deadline {
        pump(
            &mut source,
            Some(&mut chart),
            &transport,
            Duration::from_millis(50),
        );
        shown = figure(&mut chart, &mut source);
    }
    assert_eq!(shown, Some((ROW_CAP + 48).to_string()));
}
