//! State timelines drawn: a convoy a line, its runs in block cells of
//! their level's or category's colour with the state on them where it
//! fits, time ticks under the plot, a scrollbar past the plot's height,
//! and a busy row's mixed columns shaded `░` in the neutral colour.

use binnacle_chart::{Chart, ChartField, History, StateTimelineSpec, Surface, TimeWindow};
use binnacle_core::{Action, Axis, Key};
use binnacle_format::Timestamp;
use binnacle_format::facts::CategoryFacts;
use binnacle_format::palette::Level;
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_ratatui::{ChartTheme, render_chart};
use binnacle_testkit::chart::{ChartSource, Grouped, OwnedGrouped, frame_with_history};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

const NAME: Key = Key(0);
const STATE: Key = Key(1);
const SINCE: Key = Key(2);

const CONVOY: Key = Key(0);
const FROM: Key = Key(1);
const TO: Key = Key(2);
const AT: Key = Key(3);

/// A convoy: its name, its state, and the minute its state began.
type Convoy = (String, &'static str, i64);

/// A change in the log: the convoy, from and to which state, at which
/// minute.
type Change = (String, &'static str, &'static str, f64);

/// Minute `m` past 10:00 on 2026-01-01, UTC.
fn at(m: f64) -> i64 {
    (20_454 * 1440 + 600) * 60_000 + (m * 60_000.0) as i64
}

fn state_field() -> ChartField {
    let mut field = ChartField::new("State");
    let category = |value: &str, level| CategoryFacts {
        value: value.into(),
        level,
        color: None,
    };
    field.facts.categories = vec![
        category("running", Some(Level::Ok)),
        category("stalled", Some(Level::Warn)),
        category("failed", Some(Level::Critical)),
        category("idle", None),
    ];
    field
}

/// The timeline over `rows`, with `log` as its history source, drawn at
/// `width` by `height` at 11:00, after `drive` has had it: its text and,
/// beneath, each cell's colour (`o`, `w`, `c` and `n` for the levels, a
/// series index for a category, `.` for none).
fn drawn(
    rows: Vec<Convoy>,
    log: Vec<Change>,
    (width, height): (u16, u16),
    drive: impl FnOnce(&mut Chart),
) -> String {
    let mut grouped = GroupedMemory::new(
        MemorySource::<Convoy>::new(rows.len(), 3)
            .bytes_column(NAME, |c: &Convoy| Some(c.0.as_bytes().to_vec().into()))
            .text_column(NAME, |c: &Convoy| Some(c.0.clone().into()))
            .bytes_column(STATE, |c: &Convoy| Some(c.1.as_bytes().into()))
            .text_column(STATE, |c: &Convoy| Some(c.1.into()))
            .date_column(SINCE, |c: &Convoy| Some(at(c.2 as f64))),
    );
    let mut source = Grouped {
        source: &mut grouped,
        rows: &rows,
    };
    let mut history = OwnedGrouped {
        source: GroupedMemory::new(
            MemorySource::<Change>::new(log.len(), 4)
                .bytes_column(CONVOY, |c: &Change| Some(c.0.as_bytes().to_vec().into()))
                .text_column(CONVOY, |c: &Change| Some(c.0.clone().into()))
                .bytes_column(FROM, |c: &Change| Some(c.1.as_bytes().into()))
                .text_column(FROM, |c: &Change| Some(c.1.into()))
                .bytes_column(TO, |c: &Change| Some(c.2.as_bytes().into()))
                .text_column(TO, |c: &Change| Some(c.2.into()))
                .date_column(AT, |c: &Change| Some(at(c.3))),
        ),
        rows: log,
    };
    let spec = StateTimelineSpec::new(NAME, STATE)
        .time(SINCE)
        .window(TimeWindow::last("PT1H").unwrap());
    let mut chart = Chart::new(spec);
    chart.set_field(NAME, ChartField::new("Name"));
    chart.set_field(STATE, state_field());
    chart.set_history(Some(History::new(CONVOY, TO, AT).from(FROM)));
    chart.set_now(Timestamp::from_unix_millis(at(59.5)));
    let surface = Surface::new(width.into(), height.into());
    let mut frame = |chart: &mut Chart| {
        let history = Some(&mut history as &mut dyn ChartSource);
        frame_with_history(chart, &mut source, history, surface, &mut Vec::new());
    };
    for _ in 0..4 {
        frame(&mut chart);
    }
    drive(&mut chart);
    for _ in 0..2 {
        frame(&mut chart);
    }
    let history = Some(&mut history as &mut dyn ChartSource);
    let snapshot = frame_with_history(&mut chart, &mut source, history, surface, &mut Vec::new());
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    let theme = ChartTheme::ansi();
    render_chart(&snapshot, &theme, area, &mut buf);
    let (mut text, mut colours) = (String::new(), String::new());
    for y in 0..height {
        for x in 0..width {
            let cell = &buf[(x, y)];
            text.push_str(cell.symbol());
            // A run's cell is its colour behind; a label on it keeps it.
            let colour = match cell.bg {
                Color::Reset => cell.fg,
                bg => bg,
            };
            let level = theme.levels.iter().position(|&c| c == colour);
            let index = theme.series.iter().position(|&c| c == colour);
            colours.push(match (level, index, colour) {
                (Some(l), _, _) => ['o', 'w', 'c', 'n'][l],
                (None, Some(i), _) => char::from(b'0' + i as u8),
                (None, None, Color::Reset) => '.',
                _ => '?',
            });
        }
        text.push('\n');
        colours.push('\n');
    }
    format!("{text}\n{colours}")
}

fn fleet() -> Vec<Convoy> {
    vec![
        ("alpha".into(), "running", 20),
        ("bravo".into(), "failed", 52),
        ("charlie".into(), "idle", 5),
        ("delta".into(), "stalled", 35),
    ]
}

fn fleet_log() -> Vec<Change> {
    vec![
        ("alpha".into(), "idle", "running", 2.0),
        ("alpha".into(), "running", "stalled", 12.0),
        ("alpha".into(), "stalled", "running", 20.0),
        ("bravo".into(), "running", "failed", 52.0),
        ("delta".into(), "idle", "stalled", 35.0),
    ]
}

#[test]
fn a_timeline_of_convoys_runs_from_their_log_and_since() {
    insta::assert_snapshot!(drawn(fleet(), fleet_log(), (60, 6), |_| {}));
}

#[test]
fn a_timeline_of_many_convoys_scrolled_halfway() {
    let rows: Vec<Convoy> = (0..400)
        .map(|i| {
            let state = ["running", "idle", "stalled", "failed"][i % 4];
            (format!("c{i:03}"), state, (i * 7 % 60) as i64)
        })
        .collect();
    let scrolled = drawn(rows, Vec::new(), (50, 8), |chart| {
        chart.action(&Action::ScrollTo {
            axis: Axis::Rows,
            fraction: 0.5,
        });
    });
    insta::assert_snapshot!(scrolled);
}

#[test]
fn a_busy_convoys_row_shows_mixed_columns_and_a_quiet_ones_its_runs() {
    let mut log: Vec<Change> = (0..240)
        .map(|i| {
            let (from, to) = if i % 2 == 0 {
                ("idle", "running")
            } else {
                ("running", "idle")
            };
            // Busy for the first half hour only.
            ("alpha".into(), from, to, f64::from(i) * 30.0 / 240.0)
        })
        .collect();
    log.extend(fleet_log().into_iter().filter(|c| c.0 != "alpha"));
    let rows = vec![
        ("alpha".into(), "idle", 30),
        ("bravo".into(), "failed", 52),
        ("delta".into(), "stalled", 35),
    ];
    insta::assert_snapshot!(drawn(rows, log, (60, 5), |_| {}));
}
