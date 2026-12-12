//! A live bar chart in the terminal: jobs counted by phase, over the
//! testkit's fake described tables, as a script upserts and deletes rows.
//!
//! `cargo run -p binnacle-ratatui --example bar-chart`; `q` quits.

use std::collections::BTreeMap;
use std::io;
use std::thread;
use std::time::Duration;

use binnacle_chart::{BarSpec, Chart, Surface};
use binnacle_described::{DescribedSource, Received, Scope, Wire};
use binnacle_described_http::{Blocking, Endpoint, Event as Feed, Options};
use binnacle_ratatui::{ChartTheme, ColorSupport, render_chart};
use binnacle_testkit::chart::frame;
use binnacle_testkit::fake_tables::{FakeTables, Running, Step};
use ratatui::crossterm::event::{self, Event, KeyCode};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

const TABLE: &str = "jobs";
const PHASES: [&str; 5] = ["Pending", "Running", "Stalled", "Done", "Failed"];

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

fn main() -> io::Result<()> {
    let fake = FakeTables::new().generate(TABLE, 60).start()?;
    let url = fake.url().expect("a TCP server");
    let transport = Blocking::new(Options::new(Endpoint::Tcp(url)))?;
    let mut source = DescribedSource::new(TABLE, Scope::new("flotilla"));
    let mut chart: Option<Chart> = None;
    let colours = ColorSupport::from_colorterm(std::env::var("COLORTERM").ok().as_deref());
    let theme = ChartTheme::for_support(colours);
    thread::scope(|scope| {
        scope.spawn(|| play(&fake));
        let mut terminal = ratatui::init();
        let result = (|| -> io::Result<()> {
            loop {
                pump(&mut source, &mut chart, &transport);
                if chart.is_none()
                    && let Some(phase) = source.column_key("phase")
                {
                    chart = Some(Chart::new(BarSpec::new(phase)));
                }
                let size = terminal.size()?;
                let area = Rect::new(0, 1, size.width, size.height.saturating_sub(1));
                let surface = Surface::new(area.width.into(), area.height.into()).dots(1.0, 8.0);
                let snapshot = chart.as_mut().map(|c| frame(c, &mut source, surface));
                let rows = source.row_count();
                terminal.draw(|f| {
                    let title = format!("Jobs by phase, {rows} rows (q quits)");
                    let bold = Style::new().add_modifier(Modifier::BOLD);
                    f.buffer_mut().set_string(0, 0, title, bold);
                    if let Some(snapshot) = &snapshot {
                        render_chart(snapshot, &theme, area, f.buffer_mut());
                    }
                })?;
                if event::poll(Duration::from_millis(100))?
                    && let Event::Key(key) = event::read()?
                    && matches!(key.code, KeyCode::Char('q') | KeyCode::Esc)
                {
                    return Ok(());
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
