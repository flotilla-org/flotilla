//! State timelines through the Chart's public API: an entity a band down
//! the plot, its runs along time from each row's current state and its
//! `since`, recorded as rows change and end as they go, past runs from a
//! log table read once on open, scrolling over thousands of entities,
//! mixed buckets only on rows past one run a logical column, and runs
//! painted by their category's level.

use binnacle_chart::{
    Chart, ChartEffect, ChartField, ChartSchema, FieldKind, HISTORY_ROWS, History, Paint, RunMark,
    SchemaField, StateTimelineSpec, Surface, TextMeasure, TextStyle, TimeWindow,
};
use binnacle_core::{
    Action, Axis, ChangeNotice, Comparison, Condition, Key, Scalar, SortColumn, ViewSpec,
};
use binnacle_format::facts::CategoryFacts;
use binnacle_format::palette::Level;
use binnacle_format::{Role, Timestamp};
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario, OwnedGrouped};

const NAME: Key = Key(0);
const STATE: Key = Key(1);
const SINCE: Key = Key(2);

// The log's fields.
const CONVOY: Key = Key(0);
const FROM: Key = Key(1);
const TO: Key = Key(2);
const AT: Key = Key(3);

/// A convoy: its name, its state, and the minute its state began.
type Convoy = (String, &'static str, Option<i64>);

/// A change in the log: the convoy, from and to which state, at which
/// minute (and share of one).
type Change = (&'static str, &'static str, &'static str, f64);

/// Minute `m` of the hour the tests look at.
fn at(m: i64) -> i64 {
    (20_454 * 1440 + 600 + m) * 60_000
}

fn convoy(name: &str, state: &'static str, since: Option<i64>) -> Convoy {
    (name.to_owned(), state, since)
}

fn convoys_source(rows: usize) -> GroupedMemory<Convoy> {
    GroupedMemory::new(
        MemorySource::<Convoy>::new(rows, 3)
            .bytes_column(NAME, |c: &Convoy| Some(c.0.as_bytes().to_vec().into()))
            .text_column(NAME, |c: &Convoy| Some(c.0.clone().into()))
            .bytes_column(STATE, |c: &Convoy| Some(c.1.as_bytes().into()))
            .text_column(STATE, |c: &Convoy| Some(c.1.into()))
            .date_column(SINCE, |c: &Convoy| c.2.map(at)),
    )
}

fn log_source(rows: &[Change]) -> OwnedGrouped<Change> {
    let source = MemorySource::<Change>::new(rows.len(), 4)
        .bytes_column(CONVOY, |c: &Change| Some(c.0.as_bytes().into()))
        .text_column(CONVOY, |c: &Change| Some(c.0.into()))
        .bytes_column(FROM, |c: &Change| Some(c.1.as_bytes().into()))
        .text_column(FROM, |c: &Change| Some(c.1.into()))
        .bytes_column(TO, |c: &Change| Some(c.2.as_bytes().into()))
        .text_column(TO, |c: &Change| Some(c.2.into()))
        .date_column(AT, |c: &Change| Some(at(0) + (c.3 * 60_000.0) as i64));
    OwnedGrouped {
        rows: rows.to_vec(),
        source: GroupedMemory::new(source),
    }
}

/// The state field, its categories declaring levels for `running` and
/// `failed` but not `idle`.
fn state_field() -> ChartField {
    let mut field = ChartField::new("State");
    let category = |value: &str, level| CategoryFacts {
        value: value.into(),
        level,
        color: None,
    };
    field.facts.categories = vec![
        category("running", Some(Level::Ok)),
        category("failed", Some(Level::Critical)),
        category("idle", None),
    ];
    field
}

fn spec() -> StateTimelineSpec {
    StateTimelineSpec::new(NAME, STATE)
        .time(SINCE)
        .window(TimeWindow::last("PT1H").unwrap())
}

/// A timeline of `rows` on a terminal-sized surface, at minute 60. Its
/// live hour ends past now at a column's edge, as a time series's does:
/// minutes 1 to 61.
fn scenario(rows: Vec<Convoy>, width: f32, height: f32) -> ChartScenario<Convoy> {
    let mut chart = Chart::new(spec());
    chart.set_field(NAME, ChartField::new("Name"));
    chart.set_field(STATE, state_field());
    chart.set_now(Timestamp::from_unix_millis(at(60)));
    let surface = Surface::new(width, height);
    let source = convoys_source(rows.len());
    ChartScenario::new(rows, source, chart, surface)
}

fn settled(s: &mut ChartScenario<Convoy>) -> ChartFrame {
    s.frame();
    s.frame();
    s.frame()
}

/// The band labels down the left, in order.
fn bands(f: &ChartFrame) -> Vec<&str> {
    (f.texts.iter())
        .filter(|t| t.style == TextStyle::Label)
        .map(|t| t.text.as_str())
        .collect()
}

/// The runs drawn on the band at `y`, in order.
fn runs_at(f: &ChartFrame, y: f32) -> Vec<RunMark> {
    (f.runs.iter())
        .filter(|r| (r.rect.y - y).abs() < 1e-3)
        .copied()
        .collect()
}

/// The runs on the band labelled `name`, as (start, end) minutes and paint.
fn runs_of(f: &ChartFrame, name: &str) -> Vec<(i64, Option<i64>, Paint)> {
    let label = (f.texts.iter())
        .find(|t| t.style == TextStyle::Label && t.text == name)
        .unwrap_or_else(|| panic!("a band for {name}: {:?}", bands(f)));
    let minute = |t: Timestamp| (t.unix_millis() - at(0)) / 60_000;
    (runs_at(f, label.y).into_iter())
        .map(|r| (minute(r.start), r.end.map(minute), r.paint))
        .collect()
}

#[test]
fn each_convoy_is_a_band_with_its_current_run_from_its_since_painted_by_level() {
    let rows = vec![
        convoy("alpha", "running", Some(20)),
        convoy("bravo", "failed", Some(45)),
        convoy("charlie", "idle", Some(0)),
    ];
    let mut s = scenario(rows, 60.0, 8.0);
    let f = settled(&mut s);
    assert_eq!(bands(&f), ["alpha", "bravo", "charlie"]);
    let (ok, critical) = (Paint::Level(Level::Ok), Paint::Level(Level::Critical));
    assert_eq!(runs_of(&f, "alpha"), [(20, None, ok)]);
    assert_eq!(runs_of(&f, "bravo"), [(45, None, critical)]);
    // Idle declares no level: its category's place in the list.
    assert_eq!(runs_of(&f, "charlie"), [(0, None, Paint::Category(2))]);
    // A run starts where its since lies along the hour and runs to now,
    // the plot's right edge.
    let alpha = runs_at(&f, f.runs[0].rect.y)[0];
    let share = (alpha.rect.x - f.plot.x) / f.plot.width;
    assert!((share - 20.0 / 60.0).abs() < 0.03, "{share}");
    let right = alpha.rect.x + alpha.rect.width;
    assert!((right - (f.plot.x + f.plot.width)).abs() < 1.01, "{right}");
    // The states are on their runs, and the time ticks under the plot.
    let marks: Vec<&str> = (f.texts.iter())
        .filter(|t| t.style == TextStyle::Mark)
        .map(|t| t.text.as_str())
        .collect();
    assert_eq!(marks, ["running", "failed", "idle"]);
    assert!(f.texts.iter().any(|t| t.style == TextStyle::Tick));
    assert_eq!(
        f.summary.series[0].values,
        [
            ("alpha".to_owned(), "running".to_owned()),
            ("bravo".to_owned(), "failed".to_owned()),
            ("charlie".to_owned(), "idle".to_owned()),
        ]
    );
}

#[test]
fn a_critical_run_too_short_for_its_state_keeps_a_glyph() {
    let rows = vec![convoy("alpha", "failed", Some(58))];
    let mut s = scenario(rows, 60.0, 4.0);
    let f = settled(&mut s);
    let marks: Vec<&str> = (f.texts.iter())
        .filter(|t| t.style == TextStyle::Mark)
        .map(|t| t.text.as_str())
        .collect();
    assert_eq!(marks, ["!"]);
}

#[test]
fn a_changed_row_records_its_new_run_and_ends_the_last_where_it_starts() {
    let rows = vec![convoy("alpha", "running", Some(10))];
    let mut s = scenario(rows, 60.0, 4.0);
    settled(&mut s);
    s.chart.set_now(Timestamp::from_unix_millis(at(62)));
    s.edit(0, STATE, |c| (c.1, c.2) = ("failed", Some(40)));
    let f = settled(&mut s);
    let (ok, critical) = (Paint::Level(Level::Ok), Paint::Level(Level::Critical));
    assert_eq!(
        runs_of(&f, "alpha"),
        [(10, Some(40), ok), (40, None, critical)]
    );
    // A row read again saying the same is the run held.
    s.edit(0, STATE, |_| {});
    let f = settled(&mut s);
    assert_eq!(
        runs_of(&f, "alpha"),
        [(10, Some(40), ok), (40, None, critical)]
    );
}

#[test]
fn without_a_start_a_run_is_recorded_from_when_the_chart_first_sees_it() {
    let rows = vec![convoy("alpha", "running", None)];
    let mut s = scenario(rows, 60.0, 4.0);
    let f = settled(&mut s);
    let ok = Paint::Level(Level::Ok);
    assert_eq!(runs_of(&f, "alpha"), [(60, None, ok)]);
    s.chart.set_now(Timestamp::from_unix_millis(at(70)));
    let f = settled(&mut s);
    assert_eq!(runs_of(&f, "alpha"), [(60, None, ok)], "the same run");
    s.edit(0, STATE, |c| c.1 = "idle");
    let f = settled(&mut s);
    let idle = Paint::Category(2);
    assert_eq!(runs_of(&f, "alpha"), [(60, Some(70), ok), (70, None, idle)]);
}

#[test]
fn a_deleted_row_ends_its_last_run_at_the_delete_and_shows_it_if_it_returns() {
    let rows = vec![
        convoy("alpha", "running", Some(10)),
        convoy("bravo", "idle", Some(5)),
    ];
    let mut s = scenario(rows, 60.0, 4.0);
    settled(&mut s);
    s.chart.set_now(Timestamp::from_unix_millis(at(30)));
    s.remove(0);
    let f = settled(&mut s);
    assert_eq!(bands(&f), ["bravo"]);
    // Back with a run of its own: the old one ended at the delete.
    s.chart.set_now(Timestamp::from_unix_millis(at(50)));
    let rows = vec![
        convoy("alpha", "failed", Some(45)),
        convoy("bravo", "idle", Some(5)),
    ];
    s.replace(rows);
    let f = settled(&mut s);
    let (ok, critical) = (Paint::Level(Level::Ok), Paint::Level(Level::Critical));
    assert_eq!(
        runs_of(&f, "alpha"),
        [(10, Some(30), ok), (45, None, critical)]
    );
}

/// The log of three convoys' changes over the hour.
fn log() -> Vec<Change> {
    vec![
        ("alpha", "idle", "running", 5.0),
        ("alpha", "running", "failed", 15.0),
        ("alpha", "failed", "running", 20.0),
        ("bravo", "running", "idle", 30.0),
    ]
}

fn with_log(rows: Vec<Convoy>, log: &[Change]) -> ChartScenario<Convoy> {
    let mut s = scenario(rows, 60.0, 6.0);
    s.chart
        .set_history(Some(History::new(CONVOY, TO, AT).from(FROM)));
    s.history = Some(Box::new(log_source(log)));
    s
}

fn history_asks(s: &ChartScenario<Convoy>) -> Vec<ViewSpec> {
    (s.effects.iter())
        .filter_map(|e| match e {
            ChartEffect::HistoryRequested(spec) => Some((**spec).clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_log_is_read_once_on_open_for_the_window_and_gives_the_past_runs() {
    let rows = vec![
        convoy("alpha", "running", Some(20)),
        convoy("bravo", "idle", Some(30)),
    ];
    let mut s = with_log(rows, &log());
    let f = settled(&mut s);
    let asks = history_asks(&s);
    assert_eq!(asks.len(), 1, "once");
    // A range Condition on `at` covering the window, in order of time.
    let between = Comparison::Between(Scalar::Date(at(1)), Scalar::Date(at(61)));
    assert_eq!(
        asks[0].rows.filter.conditions.conditions(),
        [Condition::compare(AT, between)]
    );
    assert_eq!(asks[0].rows.sort.columns(), [SortColumn::ascending(AT)]);
    let (ok, critical, idle) = (
        Paint::Level(Level::Ok),
        Paint::Level(Level::Critical),
        Paint::Category(2),
    );
    assert_eq!(
        runs_of(&f, "alpha"),
        [
            (1, Some(5), idle),
            (5, Some(15), ok),
            (15, Some(20), critical),
            (20, None, ok),
        ]
    );
    // What bravo was before its first change is drawn from the window's
    // start.
    assert_eq!(runs_of(&f, "bravo"), [(1, Some(30), ok), (30, None, idle)]);
    // After open the chart records: no new ask, and a change is a run.
    s.chart.set_now(Timestamp::from_unix_millis(at(62)));
    s.edit(1, STATE, |c| (c.1, c.2) = ("running", Some(61)));
    let f = settled(&mut s);
    assert_eq!(history_asks(&s).len(), 1);
    let runs: Vec<(i64, Option<i64>)> = (runs_of(&f, "bravo").into_iter())
        .map(|(a, b, _)| (a, b))
        .collect();
    assert_eq!(runs, [(1, Some(30)), (30, Some(61)), (61, None)]);
}

#[test]
fn since_gives_the_current_run_its_start_past_the_last_change_the_log_has() {
    // The log ends before the change since says: the current run is
    // since's, and the one before ends there.
    let rows = vec![convoy("alpha", "failed", Some(40))];
    let mut s = with_log(rows, &log()[..1]);
    let f = settled(&mut s);
    let (ok, critical, idle) = (
        Paint::Level(Level::Ok),
        Paint::Level(Level::Critical),
        Paint::Category(2),
    );
    assert_eq!(
        runs_of(&f, "alpha"),
        [(1, Some(5), idle), (5, Some(40), ok), (40, None, critical)]
    );
}

#[test]
fn a_timeline_without_a_history_source_asks_for_none() {
    let rows = vec![convoy("alpha", "running", Some(20))];
    let mut s = scenario(rows, 60.0, 4.0);
    settled(&mut s);
    assert!(history_asks(&s).is_empty());
    assert_eq!(s.chart.history_fields(), None);
}

#[test]
fn a_history_source_is_found_by_its_roles() {
    let field = |key, name: &str, kind, roles: &[Role]| SchemaField {
        key,
        name: name.into(),
        field: ChartField::new(name),
        kind,
        roles: roles.to_vec(),
    };
    let mut schema = ChartSchema {
        fields: vec![
            field(CONVOY, "convoy", FieldKind::Text, &[]),
            field(FROM, "from", FieldKind::Text, &[Role::TransitionFrom]),
            field(TO, "to", FieldKind::Text, &[Role::TransitionTo]),
            field(AT, "at", FieldKind::Time, &[Role::Time]),
        ],
        primary_key: vec![AT, CONVOY],
    };
    assert_eq!(
        History::from_schema(&schema),
        Some(History::new(CONVOY, TO, AT).from(FROM))
    );
    schema.fields.remove(2);
    assert_eq!(History::from_schema(&schema), None, "no state it went to");
}

#[test]
fn the_history_read_is_capped_at_a_log_tables_snapshot() {
    let mut chart = Chart::new(spec());
    chart.set_history(Some(History::new(CONVOY, TO, AT)));
    chart.set_now(Timestamp::from_unix_millis(at(60)));
    chart.begin_frame(Surface::new(60.0, 6.0));
    assert!(matches!(
        chart.poll_effect(),
        Some(ChartEffect::ViewRequested(_))
    ));
    assert!(matches!(
        chart.poll_effect(),
        Some(ChartEffect::HistoryRequested(_))
    ));
    chart.history_notice(ChangeNotice::Reset(25_000));
    let requests = chart.begin_frame(Surface::new(60.0, 6.0));
    assert_eq!(requests.history, Some(0..HISTORY_ROWS));
}

#[test]
fn thousands_of_convoys_scroll_down_reading_only_the_rows_in_view() {
    let rows: Vec<Convoy> = (0..5000)
        .map(|i| convoy(&format!("c{i:04}"), "running", Some(i % 60)))
        .collect();
    let mut s = scenario(rows, 60.0, 11.0);
    let f = settled(&mut s);
    assert_eq!(bands(&f).len(), 10, "a line each in the plot");
    assert_eq!(bands(&f)[0], "c0000");
    assert!(f.scrollbar.is_some() && f.thumb.size < 0.01 && f.vertical);
    let read: u64 = (s.reads.iter())
        .filter(|(axis, _)| *axis == Axis::Rows)
        .map(|(_, r)| r.end - r.start)
        .max()
        .unwrap();
    assert!(read < 200, "read {read} rows at once");
    s.act(Action::ScrollTo {
        axis: Axis::Rows,
        fraction: 0.5,
    });
    let f = settled(&mut s);
    let first = bands(&f)[0].trim_start_matches('c').parse::<u32>().unwrap();
    assert!((2480..=2500).contains(&first), "{first}");
    assert_eq!(f.runs.len(), 10, "each band in view has its run");
    s.act(Action::ScrollBy {
        axis: Axis::Rows,
        items: 3,
    });
    let after = settled(&mut s);
    let next = bands(&after)[0]
        .trim_start_matches('c')
        .parse::<u32>()
        .unwrap();
    assert_eq!(next, first + 3);
}

/// A log of `n` changes of `name` back and forth, evenly across the hour.
fn busy(name: &'static str, n: i64) -> Vec<Change> {
    (0..n)
        .map(|i| {
            let (from, to) = if i % 2 == 0 {
                ("idle", "running")
            } else {
                ("running", "idle")
            };
            (name, from, to, i as f64 * 60.0 / n as f64)
        })
        .collect()
}

#[test]
fn mixed_buckets_appear_only_on_rows_past_one_run_a_logical_column() {
    // A 60-cell surface: the plot is about 50 columns of a minute and a bit.
    let mut log = busy("alpha", 200);
    log.extend(busy("bravo", 6));
    let rows = vec![
        convoy("alpha", "idle", None),
        convoy("bravo", "idle", Some(50)),
    ];
    let mut s = with_log(rows, &log);
    let f = settled(&mut s);
    let alpha = runs_at(&f, f.texts.iter().find(|t| t.text == "alpha").unwrap().y);
    let bravo = runs_at(&f, f.texts.iter().find(|t| t.text == "bravo").unwrap().y);
    assert!(alpha.iter().any(RunMark::mixed), "a busy row buckets");
    for mixed in alpha.iter().filter(|r| r.mixed()) {
        assert_eq!(mixed.paint, Paint::Level(Level::Neutral));
        assert!(mixed.changes > 0);
    }
    let changes: u32 = alpha.iter().map(|r| r.changes).sum();
    assert!(changes > 100, "the changes are counted: {changes}");
    assert!(
        !bravo.iter().any(RunMark::mixed),
        "a quiet row draws its runs"
    );
    assert_eq!(bravo.len(), 6, "a run every ten minutes");
}

/// A timeline of one convoy whose log changes it `n` times across the
/// hour, its row in the state the log ends in: `n` runs in the window.
fn changing(n: i64) -> ChartScenario<Convoy> {
    let log = busy("alpha", n);
    let last = log.last().map_or("idle", |c| c.2);
    with_log(vec![convoy("alpha", last, None)], &log)
}

#[test]
fn a_row_buckets_past_one_run_a_column_and_draws_runs_again_below_seven_tenths() {
    let n = settled(&mut changing(1)).plot.width.round() as i64;
    // One run a column exactly is still runs; past it, buckets.
    for (runs, mixed) in [(n, false), (n + 2, true)] {
        let f = settled(&mut changing(runs));
        assert_eq!(f.runs.iter().any(RunMark::mixed), mixed, "{runs} over {n}");
    }
    // Once bucketed, a row stays so while above 0.7 runs a column, as the
    // plot widens, and draws runs again below.
    let mut s = changing(n + 2);
    assert!(settled(&mut s).runs.iter().any(RunMark::mixed));
    s.surface = Surface::new(60.0 * 1.2, 6.0);
    assert!(
        settled(&mut s).runs.iter().any(RunMark::mixed),
        "held above 0.7"
    );
    s.surface = Surface::new(60.0 * 1.6, 6.0);
    assert!(
        !settled(&mut s).runs.iter().any(RunMark::mixed),
        "runs below 0.7"
    );
}

#[test]
fn hovering_a_run_shows_its_convoy_state_and_times() {
    let rows = vec![convoy("alpha", "running", Some(20))];
    let mut s = scenario(rows, 60.0, 4.0);
    let f = settled(&mut s);
    let run = f.runs[0];
    s.chart.hover(Some((run.rect.x + 1.0, run.rect.y + 0.5)));
    let f = s.frame();
    let tooltip = f.tooltip.expect("a tooltip");
    assert_eq!(tooltip.title, "alpha");
    assert_eq!(tooltip.rows[0].title, "State");
    assert_eq!(tooltip.rows[0].value, "running");
    assert_eq!(tooltip.rows[2].value, "now");
    assert!(f.runs[0].flags.hovered && !f.runs[0].flags.focused);
}

/// The first band's number, for convoys named `c` and a number.
fn first_band(f: &ChartFrame) -> u32 {
    bands(f)[0].trim_start_matches('c').parse().unwrap()
}

#[test]
fn a_wheel_scrolls_the_rows_landing_on_whole_ones_in_a_terminal() {
    let rows: Vec<Convoy> = (0..100)
        .map(|i| convoy(&format!("c{i:03}"), "running", Some(10)))
        .collect();
    let mut s = scenario(rows, 60.0, 11.0);
    settled(&mut s);
    s.act(Action::Scroll { dx: 0.0, dy: 2.4 });
    assert_eq!(first_band(&settled(&mut s)), 2);
    s.act(Action::Scroll { dx: 0.0, dy: 0.6 });
    assert_eq!(first_band(&settled(&mut s)), 3, "past half a row, the next");
}

#[test]
fn a_band_scrolled_partly_out_of_the_plot_is_left_out_until_wholly_in() {
    let rows: Vec<Convoy> = (0..40)
        .map(|i| convoy(&format!("c{i:02}"), "running", Some(10)))
        .collect();
    let mut s = scenario(rows, 600.0, 210.0);
    s.chart.set_text_measure(TextMeasure::Host {
        line_height: 20.0,
        char_width: 8.0,
    });
    settled(&mut s);
    s.act(Action::Scroll { dx: 0.0, dy: 10.0 });
    let f = settled(&mut s);
    assert_eq!(bands(&f)[0], "c01", "c00 is half out");
    let p = f.plot;
    assert!(f.runs.iter().all(|r| r.rect.y >= p.y));
    assert!(
        f.runs
            .iter()
            .all(|r| r.rect.y + r.rect.height <= p.y + p.height + 1e-3)
    );
}

#[test]
fn an_end_field_ends_the_current_run() {
    const FINISHED: Key = Key(3);
    type Done = (&'static str, &'static str, i64, Option<i64>);
    let rows: Vec<Done> = vec![
        ("alpha", "running", 10, Some(25)),
        ("bravo", "idle", 30, None),
    ];
    let source = MemorySource::<Done>::new(rows.len(), 4)
        .bytes_column(NAME, |c: &Done| Some(c.0.as_bytes().into()))
        .text_column(NAME, |c: &Done| Some(c.0.into()))
        .bytes_column(STATE, |c: &Done| Some(c.1.as_bytes().into()))
        .text_column(STATE, |c: &Done| Some(c.1.into()))
        .date_column(SINCE, |c: &Done| Some(at(c.2)))
        .date_column(FINISHED, |c: &Done| c.3.map(at));
    let mut chart = Chart::new(spec().end(FINISHED));
    chart.set_field(STATE, state_field());
    chart.set_now(Timestamp::from_unix_millis(at(60)));
    let surface = Surface::new(60.0, 4.0);
    let mut s = ChartScenario::new(rows, GroupedMemory::new(source), chart, surface);
    s.frame();
    s.frame();
    let f = s.frame();
    let minutes = |name: &str| -> Vec<(i64, Option<i64>)> {
        (runs_of(&f, name).into_iter())
            .map(|(a, b, _)| (a, b))
            .collect()
    };
    assert_eq!(minutes("alpha"), [(10, Some(25))]);
    assert_eq!(minutes("bravo"), [(30, None)]);
    let alpha = f.runs[0];
    let right = alpha.rect.x + alpha.rect.width;
    assert!(
        right < f.plot.x + f.plot.width - 20.0,
        "ends at 10:25: {right}"
    );
}

#[test]
fn a_spec_filled_from_the_schema_reads_the_log_again_for_its_start() {
    // Opened with no start, which the schema's `since` then fills.
    let rows = vec![convoy("alpha", "running", Some(20))];
    let mut s = scenario(rows, 60.0, 4.0);
    let window = TimeWindow::last("PT1H").unwrap();
    s.chart = Chart::new(StateTimelineSpec::new(NAME, STATE).window(window));
    s.chart.set_now(Timestamp::from_unix_millis(at(60)));
    s.chart
        .set_history(Some(History::new(CONVOY, TO, AT).from(FROM)));
    s.history = Some(Box::new(log_source(&log())));
    settled(&mut s);
    let field = |key, name: &str, kind, roles: &[Role]| SchemaField {
        key,
        name: name.into(),
        field: ChartField::new(name),
        kind,
        roles: roles.to_vec(),
    };
    let schema = ChartSchema {
        fields: vec![
            field(NAME, "name", FieldKind::Text, &[]),
            SchemaField {
                field: state_field(),
                ..field(STATE, "state", FieldKind::Text, &[Role::State])
            },
            field(SINCE, "since", FieldKind::Time, &[Role::Since]),
        ],
        primary_key: vec![NAME],
    };
    s.chart.set_schema(&schema, &Default::default());
    let f = settled(&mut s);
    assert_eq!(history_asks(&s).len(), 2, "again for the new spec");
    let starts: Vec<i64> = runs_of(&f, "alpha").into_iter().map(|r| r.0).collect();
    assert_eq!(starts, [1, 5, 15, 20]);
}

#[test]
fn recorded_runs_are_bounded_by_the_window_and_gone_once_it_moves_past() {
    let rows = vec![convoy("alpha", "running", Some(10))];
    let mut s = scenario(rows, 60.0, 4.0);
    settled(&mut s);
    s.chart.set_now(Timestamp::from_unix_millis(at(25)));
    s.edit(0, STATE, |c| (c.1, c.2) = ("idle", Some(20)));
    settled(&mut s);
    // Two hours on, the run that ended at 10:20 is out of the window ...
    s.chart.set_now(Timestamp::from_unix_millis(at(140)));
    settled(&mut s);
    // ... and no longer held: widening the window back does not bring it.
    s.chart.set_time_window(Some(TimeWindow::Range {
        from: Timestamp::from_unix_millis(at(0)),
        to: Timestamp::from_unix_millis(at(140)),
    }));
    let f = settled(&mut s);
    let starts: Vec<i64> = runs_of(&f, "alpha").into_iter().map(|r| r.0).collect();
    assert_eq!(starts, [20]);
}

#[test]
fn a_row_back_in_its_state_after_a_delete_starts_another_run() {
    // No since: the runs are when the chart saw them.
    let rows = vec![
        convoy("alpha", "running", None),
        convoy("bravo", "idle", None),
    ];
    let mut s = scenario(rows, 60.0, 4.0);
    s.chart.set_now(Timestamp::from_unix_millis(at(10)));
    settled(&mut s);
    s.chart.set_now(Timestamp::from_unix_millis(at(20)));
    s.remove(0);
    settled(&mut s);
    s.chart.set_now(Timestamp::from_unix_millis(at(30)));
    s.replace(vec![
        convoy("alpha", "running", None),
        convoy("bravo", "idle", None),
    ]);
    let f = settled(&mut s);
    let ok = Paint::Level(Level::Ok);
    assert_eq!(runs_of(&f, "alpha"), [(10, Some(20), ok), (30, None, ok)]);
}

#[test]
fn a_run_its_end_field_ended_stays_one_run_when_read_again() {
    const FINISHED: Key = Key(3);
    type Done = (&'static str, &'static str, Option<i64>);
    let rows: Vec<Done> = vec![("alpha", "running", None)];
    let source = MemorySource::<Done>::new(rows.len(), 4)
        .bytes_column(NAME, |c: &Done| Some(c.0.as_bytes().into()))
        .text_column(NAME, |c: &Done| Some(c.0.into()))
        .bytes_column(STATE, |c: &Done| Some(c.1.as_bytes().into()))
        .text_column(STATE, |c: &Done| Some(c.1.into()))
        .date_column(SINCE, |_: &Done| None)
        .date_column(FINISHED, |c: &Done| c.2.map(at));
    let mut chart = Chart::new(spec().end(FINISHED));
    chart.set_field(STATE, state_field());
    chart.set_now(Timestamp::from_unix_millis(at(10)));
    let surface = Surface::new(60.0, 4.0);
    let mut s = ChartScenario::new(rows, GroupedMemory::new(source), chart, surface);
    let settle = |s: &mut ChartScenario<Done>| {
        s.frame();
        s.frame();
        s.frame()
    };
    settle(&mut s);
    s.chart.set_now(Timestamp::from_unix_millis(at(25)));
    s.edit(0, FINISHED, |c| c.2 = Some(25));
    settle(&mut s);
    // Read again later, saying the same.
    s.chart.set_now(Timestamp::from_unix_millis(at(40)));
    s.edit(0, FINISHED, |_| {});
    let f = settle(&mut s);
    let runs: Vec<(i64, Option<i64>)> = (runs_of(&f, "alpha").into_iter())
        .map(|(a, b, _)| (a, b))
        .collect();
    assert_eq!(runs, [(10, Some(25))]);
}

#[test]
fn without_a_window_the_log_starts_the_timeline_at_its_earliest_change() {
    let rows = vec![
        convoy("alpha", "running", Some(20)),
        convoy("bravo", "idle", Some(30)),
    ];
    let mut s = with_log(rows, &log());
    let mut chart = Chart::new(StateTimelineSpec::new(NAME, STATE).time(SINCE));
    chart.set_field(NAME, ChartField::new("Name"));
    chart.set_field(STATE, state_field());
    chart.set_now(Timestamp::from_unix_millis(at(60)));
    chart.set_history(Some(History::new(CONVOY, TO, AT).from(FROM)));
    s.chart = chart;
    let f = settled(&mut s);
    let asks = history_asks(&s);
    assert!(asks[0].rows.filter.conditions.conditions().is_empty());
    let (ok, critical, idle) = (
        Paint::Level(Level::Ok),
        Paint::Level(Level::Critical),
        Paint::Category(2),
    );
    // Alpha's first change is the log's earliest: what it was in before
    // has no start to draw from, so it is left out (not drawn from 1970).
    assert_eq!(
        runs_of(&f, "alpha"),
        [(5, Some(15), ok), (15, Some(20), critical), (20, None, ok)]
    );
    assert_eq!(runs_of(&f, "bravo"), [(5, Some(30), ok), (30, None, idle)]);
    let left = f.runs.iter().map(|r| r.rect.x).fold(f32::MAX, f32::min);
    assert!((left - f.plot.x).abs() < 1e-3, "the domain starts at 10:05");
}

#[test]
fn rows_with_a_null_entity_keep_no_runs_and_share_none() {
    type Named = (Option<&'static str>, &'static str, i64);
    let rows: Vec<Named> = vec![
        (None, "running", 10),
        (Some("alpha"), "idle", 20),
        (None, "failed", 30),
    ];
    let name = |c: &Named| c.0;
    let source = MemorySource::<Named>::new(rows.len(), 3)
        .bytes_column(NAME, move |c: &Named| name(c).map(|n| n.as_bytes().into()))
        .text_column(NAME, move |c: &Named| name(c).map(Into::into))
        .bytes_column(STATE, |c: &Named| Some(c.1.as_bytes().into()))
        .text_column(STATE, |c: &Named| Some(c.1.into()))
        .date_column(SINCE, |c: &Named| Some(at(c.2)));
    let mut chart = Chart::new(spec());
    chart.set_field(STATE, state_field());
    chart.set_now(Timestamp::from_unix_millis(at(60)));
    // The log names a null convoy too.
    let log: Vec<Change> = vec![("", "idle", "running", 5.0)];
    let changes = MemorySource::<Change>::new(log.len(), 4)
        .bytes_column(CONVOY, |_: &Change| None)
        .text_column(CONVOY, |_: &Change| None)
        .bytes_column(FROM, |c: &Change| Some(c.1.as_bytes().into()))
        .text_column(FROM, |c: &Change| Some(c.1.into()))
        .bytes_column(TO, |c: &Change| Some(c.2.as_bytes().into()))
        .text_column(TO, |c: &Change| Some(c.2.into()))
        .date_column(AT, |c: &Change| Some(at(0) + (c.3 * 60_000.0) as i64));
    chart.set_history(Some(History::new(CONVOY, TO, AT).from(FROM)));
    let surface = Surface::new(60.0, 4.0);
    let mut s = ChartScenario::new(rows, GroupedMemory::new(source), chart, surface);
    s.history = Some(Box::new(OwnedGrouped {
        rows: log,
        source: GroupedMemory::new(changes),
    }));
    s.frame();
    s.frame();
    let f = s.frame();
    assert_eq!(f.bands.len(), 3);
    let minute = |t: Timestamp| (t.unix_millis() - at(0)) / 60_000;
    let runs: Vec<(i64, Option<i64>)> = (f.runs.iter())
        .map(|r| (minute(r.start), r.end.map(minute)))
        .collect();
    assert_eq!(runs, [(20, None)], "alpha's alone");
}

#[test]
fn the_log_once_read_takes_no_more_notices_and_its_runs_stay_as_they_are() {
    let rows = vec![
        convoy("alpha", "running", Some(20)),
        convoy("bravo", "idle", Some(30)),
    ];
    let mut s = with_log(rows, &log());
    let before = settled(&mut s);
    // The log changes after open, and its notices come in.
    s.chart
        .history_notice(ChangeNotice::Inserted { at: 4, n: 1 });
    s.chart.history_notice(ChangeNotice::ContentChanged(0..4));
    s.chart.history_notice(ChangeNotice::Reset(9));
    let requests = s.chart.begin_frame(Surface::new(60.0, 6.0));
    assert_eq!(requests.history, None, "no rows asked again");
    let after = settled(&mut s);
    assert_eq!(history_asks(&s).len(), 1);
    assert_eq!(runs_of(&after, "alpha"), runs_of(&before, "alpha"));
    assert_eq!(runs_of(&after, "bravo"), runs_of(&before, "bravo"));
}
