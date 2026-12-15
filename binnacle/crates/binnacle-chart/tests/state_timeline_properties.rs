//! State timelines, for any log and any current rows: each band's marks
//! lie in the plot in order along time and never overlap; a row with too
//! few runs to pass the hysteresis band's lower edge draws no mixed mark;
//! a run starts only at a change the log has, a row's since, the window's
//! start or when the chart first saw it; and a row's current run is open.

use std::collections::{BTreeMap, BTreeSet};

use binnacle_chart::{Chart, History, RunMark, StateTimelineSpec, Surface, TextStyle, TimeWindow};
use binnacle_core::Key;
use binnacle_format::Timestamp;
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario, OwnedGrouped};
use hegel::TestCase;
use hegel::generators as gs;

const NAME: Key = Key(0);
const STATE: Key = Key(1);
const SINCE: Key = Key(2);

const CONVOY: Key = Key(0);
const FROM: Key = Key(1);
const TO: Key = Key(2);
const AT: Key = Key(3);

/// 2026-01-01 at 10:00 UTC.
const T0: i64 = 1_767_261_600_000;
const HOUR: i64 = 3_600_000;

const NAMES: [&str; 4] = ["alpha", "bravo", "charlie", "delta"];
const STATES: [&str; 3] = ["running", "idle", "failed"];

type Convoy = (&'static str, &'static str, Option<i64>);
type Change = (&'static str, &'static str, &'static str, i64);

#[hegel::test(test_cases = 80)]
fn a_timelines_marks_keep_to_their_band_in_order_and_start_only_at_known_times(tc: TestCase) {
    let width = tc.draw(gs::integers::<u16>().min_value(24).max_value(100));
    let entities = tc.draw(gs::integers::<usize>().min_value(1).max_value(4));
    let changes = tc.draw(gs::integers::<usize>().min_value(0).max_value(300));
    let mut log: Vec<Change> = Vec::new();
    for _ in 0..changes {
        let name = NAMES[tc.draw(gs::integers::<usize>().max_value(entities - 1))];
        let from = STATES[tc.draw(gs::integers::<usize>().max_value(2))];
        let to = STATES[tc.draw(gs::integers::<usize>().max_value(2))];
        // Some before the window, which the log's read leaves out.
        let at = T0
            + tc.draw(
                gs::integers::<i64>()
                    .min_value(-HOUR / 4)
                    .max_value(HOUR - 1),
            );
        log.push((name, from, to, at));
    }
    let rows: Vec<Convoy> = (0..entities)
        .map(|i| {
            let state = STATES[tc.draw(gs::integers::<usize>().max_value(2))];
            let since = (tc.draw(gs::booleans()))
                .then(|| T0 + tc.draw(gs::integers::<i64>().min_value(0).max_value(HOUR - 1)));
            (NAMES[i], state, since)
        })
        .collect();
    let now = T0 + HOUR - 1;
    let (f, (from, to)) = timeline(rows.clone(), &log, width, now);
    let p = f.plot;
    let mut by_band: BTreeMap<String, Vec<RunMark>> = BTreeMap::new();
    for label in f.texts.iter().filter(|t| t.style == TextStyle::Label) {
        let runs: Vec<RunMark> = (f.runs.iter())
            .filter(|r| (r.rect.y - label.y).abs() < 1e-3)
            .copied()
            .collect();
        by_band.insert(label.text.clone(), runs);
    }
    assert_eq!(by_band.len(), entities, "a band each");
    let columns = f64::from(p.width);
    for (name, runs) in &by_band {
        for r in runs {
            assert!(r.rect.x >= p.x - 1e-3 && r.rect.x + r.rect.width <= p.x + p.width + 1e-3);
            assert!(r.rect.width > 0.0);
        }
        for pair in runs.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(
                a.rect.x + a.rect.width <= b.rect.x + 1e-3,
                "{name}: {a:?} {b:?}"
            );
            assert!(a.start < b.start);
        }
        // At most one run a change in the window, one before the first,
        // and the current one.
        let changed = (log.iter())
            .filter(|c| c.0 == name && c.3 >= from && c.3 <= to)
            .count();
        if (changed + 2) as f64 / columns <= 0.7 {
            assert!(
                !runs.iter().any(RunMark::mixed),
                "{name}: {changed} changes"
            );
        }
        let row = rows.iter().find(|r| r.0 == name).unwrap();
        let mut known: BTreeSet<i64> = (log.iter()).filter(|c| c.0 == name).map(|c| c.3).collect();
        known.extend(row.2);
        known.extend([from, now]);
        for r in runs.iter().filter(|r| !r.mixed()) {
            let start = r.start.unix_millis();
            assert!(known.contains(&start), "{name}: a run from {start}");
        }
        if let Some(last) = runs.last().filter(|r| !r.mixed()) {
            assert_eq!(last.end, None, "{name}'s current run is open");
        }
    }
}

/// The timeline over `rows` with `log` as its history, settled, and the
/// window's edges as the history view's range Condition gives them.
fn timeline(rows: Vec<Convoy>, log: &[Change], width: u16, now: i64) -> (ChartFrame, (i64, i64)) {
    let source = MemorySource::<Convoy>::new(rows.len(), 3)
        .bytes_column(NAME, |c: &Convoy| Some(c.0.as_bytes().into()))
        .text_column(NAME, |c: &Convoy| Some(c.0.into()))
        .bytes_column(STATE, |c: &Convoy| Some(c.1.as_bytes().into()))
        .text_column(STATE, |c: &Convoy| Some(c.1.into()))
        .date_column(SINCE, |c: &Convoy| c.2);
    let history = MemorySource::<Change>::new(log.len(), 4)
        .bytes_column(CONVOY, |c: &Change| Some(c.0.as_bytes().into()))
        .text_column(CONVOY, |c: &Change| Some(c.0.into()))
        .bytes_column(FROM, |c: &Change| Some(c.1.as_bytes().into()))
        .text_column(FROM, |c: &Change| Some(c.1.into()))
        .bytes_column(TO, |c: &Change| Some(c.2.as_bytes().into()))
        .text_column(TO, |c: &Change| Some(c.2.into()))
        .date_column(AT, |c: &Change| Some(c.3));
    let spec = StateTimelineSpec::new(NAME, STATE)
        .time(SINCE)
        .window(TimeWindow::last("PT1H").unwrap());
    let mut chart = Chart::new(spec);
    chart.set_history(Some(History::new(CONVOY, TO, AT).from(FROM)));
    chart.set_now(Timestamp::from_unix_millis(now));
    let surface = Surface::new(f32::from(width), 8.0);
    let mut s = ChartScenario::new(rows, GroupedMemory::new(source), chart, surface);
    s.history = Some(Box::new(OwnedGrouped {
        rows: log.to_vec(),
        source: GroupedMemory::new(history),
    }));
    for _ in 0..3 {
        s.frame();
    }
    let f = s.frame();
    let edges = (s.effects.iter()).find_map(|e| match e {
        binnacle_chart::ChartEffect::HistoryRequested(spec) => {
            let condition = spec.rows.filter.conditions.conditions().first()?.clone();
            match condition.kind {
                binnacle_core::ConditionKind::Compare(binnacle_core::Comparison::Between(
                    binnacle_core::Scalar::Date(a),
                    binnacle_core::Scalar::Date(b),
                )) => Some((a, b)),
                _ => None,
            }
        }
        _ => None,
    });
    (f, edges.expect("the log read for the window"))
}
