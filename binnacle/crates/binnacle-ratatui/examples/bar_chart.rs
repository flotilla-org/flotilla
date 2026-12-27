//! A live bar chart in the terminal: jobs counted by phase, over the
//! testkit's fake described tables, as a script upserts and deletes rows.
//!
//! `buck2 run //binnacle:binnacle-ratatui-example-bar-chart`. The arrows move
//! focus across the bars, Space picks a slice, Enter drills down, Esc
//! clears; `t` turns the chart into the next type (bar, stat, gauge, bar
//! gauge); `q` quits.

use std::collections::BTreeMap;
use std::io;
use std::thread;
use std::time::Duration;

use binnacle_chart::{
    BarSpec, Chart, ChartEffect, ChartSpec, GaugeSpec, GaugeStyle, StatSpec, Surface,
};
use binnacle_core::{AggregateValue, Key};
use binnacle_described::{DescribedSource, Received, Scope, Wire};
use binnacle_described_http::{Blocking, Endpoint, Event as Feed, Options};
use binnacle_ratatui::{ChartTheme, ColorSupport, Keymap, render_chart};
use binnacle_testkit::chart::frame;
use binnacle_testkit::fake_tables::{FakeTables, Running, Step};
use ratatui::crossterm::event::{self, Event, KeyCode};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

const TABLE: &str = "jobs";
const PHASES: [&str; 5] = ["Pending", "Running", "Stalled", "Done", "Failed"];

/// The chart types `t` steps through, over the phase field.
fn spec(kind: usize, phase: Key) -> (ChartSpec, &'static str) {
    let count = || vec![AggregateValue::count()];
    match kind % 4 {
        0 => (BarSpec::new(phase).into(), "Jobs by phase"),
        1 => (StatSpec::new(AggregateValue::count()).into(), "Jobs"),
        2 => (
            GaugeSpec::new(count()).label(phase).into(),
            "Jobs by phase, gauges",
        ),
        _ => {
            let bars = GaugeSpec::new(count()).label(phase).style(GaugeStyle::Bar);
            (bars.into(), "Jobs by phase, bar gauges")
        }
    }
}

/// What the status line says of an Effect the host acts on.
fn said(effect: &ChartEffect) -> Option<String> {
    match effect {
        ChartEffect::SlicesChanged(slices) => Some(format!("{} slices picked", slices.len())),
        ChartEffect::Activated { drill_down, .. } => Some(format!(
            "drill down: {} conditions",
            drill_down.conditions.len()
        )),
        _ => None,
    }
}

/// Gives the source what has come, opening each watch it asks for, and the
/// chart the notices that follow.
fn pump(source: &mut DescribedSource, chart: &mut Option<Chart>, transport: &Blocking) {
    loop {
        if let Some(request) = source.poll_request() {
            transport.open(request);
        }
        let received = match transport.try_recv() {
            Some(Feed::Message(message)) => source.receive(message),
            Some(Feed::Ended) => source.ended(),
            Some(_) => continue,
            None => return,
        };
        if let (Received::Applied(notices), Some(chart)) = (received, chart.as_mut()) {
            for (axis, notice) in notices {
                chart.notice(axis, notice);
            }
        }
    }
}

/// Plays live changes forever: a job moves on a phase, a new one comes, or
/// a finished one goes.
fn play(fake: &Running) {
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = 1_000;
    loop {
        thread::sleep(Duration::from_millis(250));
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let mut row = BTreeMap::new();
        let step = match seed % 4 {
            0 => {
                next += 1;
                row.insert("id".to_owned(), Wire::Int(next.into()));
                row.insert("phase".to_owned(), Wire::Text("Pending".into()));
                Step::Upsert {
                    table: TABLE.into(),
                    row,
                }
            }
            1 => Step::Delete {
                table: TABLE.into(),
                key: vec![Wire::Int(i128::from(seed % 60))],
            },
            _ => {
                let phase = PHASES[(seed >> 8) as usize % PHASES.len()];
                row.insert("id".to_owned(), Wire::Int(i128::from((seed >> 16) % next)));
                row.insert("phase".to_owned(), Wire::Text(phase.into()));
                Step::Upsert {
                    table: TABLE.into(),
                    row,
                }
            }
        };
        fake.push(step);
    }
}

/// Hands an Effect the pump answers to the source, as `frame` would.
fn requeue(chart: &mut Chart, source: &mut DescribedSource, effect: ChartEffect) {
    use binnacle_testkit::chart::ChartSource;
    match effect {
        ChartEffect::ViewRequested(spec) => {
            for (axis, notice) in source.view(&spec).notices {
                chart.notice(axis, notice);
            }
        }
        ChartEffect::Locate(key) => {
            let at = source.locate(binnacle_core::Axis::Rows, key);
            chart.located(key, at);
        }
        _ => {}
    }
}

fn main() -> io::Result<()> {
    let fake = FakeTables::new().generate(TABLE, 60).start()?;
    let url = fake.url().expect("a TCP server");
    let transport = Blocking::new(Options::new(Endpoint::Tcp(url)))?;
    let mut source = DescribedSource::new(TABLE, Scope::new("flotilla"));
    let mut chart: Option<Chart> = None;
    let colours = ColorSupport::from_colorterm(std::env::var("COLORTERM").ok().as_deref());
    let theme = ChartTheme::for_support(colours);
    let keymap = Keymap::default();
    let mut status = String::from("t changes the type, q quits");
    let mut kind = 0;
    let mut title = "Jobs by phase";
    thread::scope(|scope| {
        scope.spawn(|| play(&fake));
        let mut terminal = ratatui::init();
        let result = (|| -> io::Result<()> {
            loop {
                pump(&mut source, &mut chart, &transport);
                if chart.is_none()
                    && let Some(phase) = source.column_key("phase")
                {
                    let (spec, named) = spec(kind, phase);
                    (chart, title) = (Some(Chart::new(spec)), named);
                }
                let size = terminal.size()?;
                let area = Rect::new(0, 1, size.width, size.height.saturating_sub(1));
                let surface = Surface::new(area.width.into(), area.height.into()).dots(1.0, 8.0);
                if let Some(c) = chart.as_mut() {
                    // The pump answers the Effects it can; the rest are the host's.
                    let effects: Vec<ChartEffect> =
                        std::iter::from_fn(|| c.poll_effect()).collect();
                    for effect in effects {
                        match said(&effect) {
                            Some(text) => status = text,
                            None => requeue(c, &mut source, effect),
                        }
                    }
                }
                let snapshot = chart.as_mut().map(|c| frame(c, &mut source, surface));
                let rows = source.row_count();
                terminal.draw(|f| {
                    let title = format!("{title}, {rows} rows. {status}");
                    let bold = Style::new().add_modifier(Modifier::BOLD);
                    f.buffer_mut().set_string(0, 0, title, bold);
                    if let Some(snapshot) = &snapshot {
                        render_chart(snapshot, &theme, area, f.buffer_mut());
                    }
                })?;
                if event::poll(Duration::from_millis(100))?
                    && let Event::Key(key) = event::read()?
                {
                    if key.code == KeyCode::Char('q') {
                        return Ok(());
                    }
                    if key.code == KeyCode::Char('t') {
                        // The next frame opens the next type afresh.
                        (kind, chart) = (kind + 1, None);
                        continue;
                    }
                    if let (Some(action), Some(c)) = (keymap.action(&key), chart.as_mut()) {
                        c.action(&action);
                    }
                }
            }
        })();
        ratatui::restore();
        // The script plays forever; leaving the process ends it.
        std::process::exit(match result {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        });
    })
}
