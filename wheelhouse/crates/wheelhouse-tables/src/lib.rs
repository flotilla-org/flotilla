//! Tables for the native table control: canned ones (#506), binnacle
//! In-Memory Table Sources over data generated here, as binnacle's ratatui
//! demo (`binnacle-demo`) has them, described ones (#529), read live
//! from a server by their link, and given ones: plain-text cells, as a
//! Rich Text table Embed has them (#561). Each is a Table Source and the text its
//! cells draw; the Grid over it is the host's, which pumps it each frame.
//! Nothing here does I/O or reads a clock: a host gives the time, and serves
//! what each [`Reads`] asks.

mod acts;
mod addressee;
mod cards;
mod described;
mod feed;
pub mod inbox;
mod items;
mod linked;
mod list;
mod menu;
mod opens;
mod page;
mod port;
mod provider;
mod readiness;
mod replies;
mod row_menu;
mod row_runs;
mod runs;
mod selecting;
mod states;
mod subjects;
mod summary;

pub use acts::{Act, Acting, Acts, Button, Field, FieldKind};
pub use described::{row_at, Link};
pub use feed::{Fed, Feed};
pub use linked::Offer;
pub use list::{List, Tab};
pub use menu::{Chip, MenuValue, MenuView};
pub use page::{PageButton, PageRow};
pub use port::{refusal, Ask, Came, Reads, Refused, Slot};
pub use provider::{Provider, Standing};
pub use readiness::{readiness, Observed, KEY_READINESS, UNKNOWN};
pub use replies::{Replies, Reply, Sending};
pub use row_menu::{Asked, Owner, RowMenu};
pub use row_runs::{Ended, Refusal};
pub use runs::{Answer, Ticket};
pub use selecting::Item;
pub use states::{Convoy, CrewRead, StateRead};
pub use subjects::{
    conversation_of, has_crew, Crew, Member, Subject, Subjects, TableId, KEY_BADGES, KEY_INBOX, KEY_PARENT, KEY_STATE, SOURCE,
};
pub use summary::Line;

use std::borrow::Cow;
use std::fmt::Write;
use std::ops::Range;
use std::time::Duration;

use binnacle_core::{
    Availability, Axis, AxisConfig, Distinct, DistinctQuery, Effect, FacetRoute, FindDirection, FindMatch, FindQuery, Grid, ItemKind, Key,
    Located, Outline, Position, Scalar, Stamped, Support, TextQuery, TextSupport, ViewSpec, Viewport,
};
use binnacle_format::Timestamp;
use binnacle_memory::column_filter::value_label;
use binnacle_memory::copy::{gather, CopyText};
use binnacle_memory::{pump, FindCount, FindStep, IdentitySource, MemorySource, Moved, PumpSource, Viewed};

/// The tables, by the name a host opens them with.
pub const NAMES: [&str; 3] = ["records", "huge", "live"];

/// Random bytes, to name a run of a verb with.
pub type Random = fn() -> [u8; 16];

/// The host's measures, in its unit (pixels): a line of text and the width
/// of a digit, which the tables' default sizes are counted in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub line: f32,
    pub digit: f32,
}

impl Metrics {
    /// These measures at least a pixel each: the Grid needs positive sizes,
    /// whatever the host measured.
    fn positive(self) -> Metrics {
        Metrics { line: self.line.max(1.0), digit: self.digit.max(1.0) }
    }
}

const RECORDS: usize = 1000;
/// The most records the source hides, fewer than the Grid's own cap.
const RECORD_HIDE_CAP: usize = 100;
const HEADERS: [&str; 6] = ["id", "name", "weight", "crew", "port", "shipped"];

const HUGE_ROWS: u64 = 1_000_000_000_000_000;
const HUGE_COLS: u64 = 12;

const TICKERS: usize = 200;
/// The live table lists a new ticker every this many ticks, up to [`LISTED`].
const LISTING: u32 = 8;
const LISTED: usize = 240;
const TICKER_HEADERS: [&str; 3] = ["ticker", "price", "load"];
const TICK: Duration = Duration::from_millis(250);
/// The most missed ticks [`Table::tick`] replays at once.
const CATCH_UP: u32 = 4;

const NAMES_: [&str; 8] = ["anchor", "bosun", "capstan", "davit", "ensign", "fathom", "galley", "hawser"];
const PORTS: [&str; 9] = ["Aberdeen", "Bergen", "Cádiz", "Dunedin", "Esbjerg", "Funchal", "Gdańsk", "Halifax", "Île d'Yeu"];

struct Record {
    id: i64,
    name: String,
    /// Missing for every seventh record, to show nulls.
    weight: Option<f64>,
    crew: i64,
    /// Missing for every eleventh record.
    port: Option<&'static str>,
    /// When it shipped, a day in 2024 in milliseconds since the Unix epoch;
    /// missing for every thirteenth record.
    shipped: Option<i64>,
}

impl Record {
    fn generate(i: usize) -> Record {
        // A cheap scramble so the columns are not already in order.
        let h = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40;
        Record {
            id: i as i64,
            name: format!("{} {}", NAMES_[(h % 8) as usize], h % 97),
            weight: (!i.is_multiple_of(7)).then_some((h % 10_000) as f64 / 10.0),
            crew: (h % 13) as i64,
            port: (!i.is_multiple_of(11)).then(|| PORTS[((h >> 4) % 9) as usize]),
            shipped: (!i.is_multiple_of(13)).then(|| {
                let Scalar::Date(start) = Scalar::date(2024, 1, 1) else { unreachable!("a date") };
                start + ((h >> 8) % 366) as i64 * 86_400_000
            }),
        }
    }
}

/// A row of the live table.
struct Ticker {
    name: String,
    price: f64,
    /// Between 0 and 1.
    load: f64,
}

/// Tickers whose values change every [`TICK`].
struct Live {
    rows: Vec<Ticker>,
    source: Box<MemorySource<Ticker>>,
    /// A xorshift state, so runs repeat.
    seed: u64,
    /// When the next tick is due, on the host's clock.
    next: Duration,
    since_listing: u32,
}

impl Live {
    fn new() -> Live {
        let mut live = Live {
            rows: Vec::new(),
            source: Box::new(
                MemorySource::<Ticker>::new(TICKERS, TICKER_HEADERS.len())
                    .bytes_column(Key(0), |t| Some(Cow::Borrowed(t.name.as_bytes())))
                    .f64_column(Key(1), |t| Some(t.price))
                    .f64_column(Key(2), |t| Some(t.load)),
            ),
            seed: 0x2545_F491_4F6C_DD1D,
            next: Duration::ZERO,
            since_listing: 0,
        };
        live.rows = (0..TICKERS).map(|i| live.ticker(i)).collect();
        live
    }

    fn ticker(&mut self, i: usize) -> Ticker {
        Ticker { name: format!("{} {}", NAMES_[i % 8].to_uppercase(), i / 8), price: 10.0 + self.random() * 990.0, load: self.random() }
    }

    /// A number in `0..1`.
    fn random(&mut self) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Moves about a quarter of the tickers, now and then lists a new one,
    /// and tells the Grid what changed.
    fn tick(&mut self, grid: &mut Grid) {
        for i in 0..self.rows.len() {
            if self.random() >= 0.25 {
                continue;
            }
            let (step, load) = (self.random() - 0.5, self.random() - 0.5);
            let t = &mut self.rows[i];
            t.price = (t.price * (1.0 + step * 0.04)).max(0.01);
            t.load = (t.load + load * 0.2).clamp(0.0, 1.0);
            for col in [Key(1), Key(2)] {
                for (axis, notice) in self.source.changed(&self.rows, i, col) {
                    grid.notify(axis, notice);
                }
            }
        }
        self.since_listing += 1;
        if self.since_listing >= LISTING && self.rows.len() < LISTED {
            self.since_listing = 0;
            let ticker = self.ticker(self.rows.len());
            self.rows.push(ticker);
            for (axis, notice) in self.source.appended(&self.rows, &[]) {
                grid.notify(axis, notice);
            }
        }
    }
}

/// The huge table: Keys are Positions on both axes, and nothing sorts.
struct Huge {
    rows: IdentitySource,
    cols: IdentitySource,
}

impl Huge {
    fn axis(&self, axis: Axis) -> &IdentitySource {
        match axis {
            Axis::Rows => &self.rows,
            Axis::Cols => &self.cols,
        }
    }
}

impl PumpSource for Huge {
    fn locate(&mut self, axis: Axis, key: Key) -> Located {
        self.axis(axis).locate(key)
    }
}

/// How far either side of the Gap between two headers a press grabs their
/// border, in the host's points: as binnacle's web host does for a fine
/// pointer. Rows have no Gap, so without it they could not be resized.
const BORDER_GRAB: f32 = 3.0;

/// A Grid for a table, its borders grabbed [`BORDER_GRAB`] either side.
fn new_grid(rows: AxisConfig, cols: AxisConfig) -> Grid {
    let mut grid = Grid::new(rows, cols);
    grid.set_border_grab(BORDER_GRAB);
    grid
}

/// A list's row: its two lines, and room round them.
const LIST_LINES: f32 = 2.2;

/// `text` from byte `at` with its first letter a capital.
fn capitalize(text: &mut String, at: usize) {
    if let Some(first) = text[at..].chars().next() {
        text.replace_range(at..at + first.len_utf8(), &first.to_uppercase().to_string());
    }
}

fn capitalized(text: &str) -> String {
    let mut text = text.to_owned();
    capitalize(&mut text, 0);
    text
}

/// A given table's columns size to their text, within these many digits.
const CELLS_MIN_DIGITS: f32 = 4.0;
const CELLS_MAX_DIGITS: f32 = 40.0;

/// A given table's cells, the header row apart.
struct Cells {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    right: Vec<bool>,
    source: Box<MemorySource<Vec<String>>>,
    /// An items table's items (`items`), which its rows show.
    feed: Option<items::Feed>,
}

enum Kind {
    Records { rows: Vec<Record>, source: Box<MemorySource<Record>> },
    Cells(Cells),
    Huge(Huge),
    Live(Live),
    Described(Box<described::Described>),
}

/// A canned table: its Table Source and the text its cells draw.
pub struct Table {
    kind: Kind,
    /// The measures its Grid's sizes are in, as last set.
    metrics: Metrics,
    find: Find,
    /// The rows' quick filter of the last View Spec asked for.
    quick: Option<TextQuery>,
    /// The column menu, while open.
    menu: Option<menu::Menu>,
    /// The text of the last copy, until the host takes it.
    copied: Option<String>,
    note: Option<Note>,
    /// Bumped whenever a cell's or header's text may have changed: the host
    /// keeps the text it read until this moves.
    revision: u64,
    /// When the table said, at its last tick, that it would change by
    /// itself (a live table's tick, a relative date).
    due: Option<Duration>,
    selecting: selecting::Selecting,
    acts: acts::Read,
    summary: summary::Lines,
    row_runs: row_runs::RowRuns,
    page: page::Page,
}

/// How long the status line says a copy failed.
const NOTE: Duration = Duration::from_secs(4);

/// What the status line says for a while: its `until` is set at the first
/// tick after it, as only a tick knows the host's clock.
struct Note {
    text: String,
    until: Option<Duration>,
}

/// What a `CopyRequested` Effect names.
struct Copy {
    rows: Vec<Range<Position>>,
    cols: Vec<Range<Position>>,
    row_labels: bool,
}

/// How many Positions `runs` hold.
fn count(runs: &[Range<Position>]) -> u64 {
    runs.iter().map(|r| r.end.saturating_sub(r.start)).sum()
}

/// `n` with its thousands apart: 1,000,000.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl CopyText for Table {
    fn cell(&self, row: Key, col: Key) -> String {
        Table::cell(self, row, col).text
    }

    fn group_label(&self, _: Key, outline: &Outline) -> String {
        let value = outline.group.as_ref().map_or("", |g| value_label(&g.value));
        match outline.kind {
            ItemKind::GrandTotal => "Grand total".into(),
            ItemKind::Subtotal => format!("{value} total"),
            _ => value.into(),
        }
    }

    fn row_header(&self, row: Key, position: Position) -> String {
        self.header(Axis::Rows, row, position)
    }
}

/// What the host's find bar shows: the Find Query in force, the last
/// step's place among the matches, and the count, kept until the query or
/// the data changes.
#[derive(Default)]
struct Find {
    query: Option<FindQuery>,
    step: Option<FindStep>,
    count: Option<FindCount>,
}

/// Where the last find step landed among the matches, as the find bar says
/// it: its 0-based `index` if the source gave one, and whether it wrapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stepped {
    pub index: Option<u64>,
    pub wrapped: bool,
}

/// A Table Source that keeps what its last find step found, which
/// [`pump`] answers the Grid with but does not hand on.
///
/// It forwards every `PumpSource` method by hand. A method binnacle adds
/// with a default body would answer with that default instead of the
/// wrapped source's: add it here when the pin moves.
struct Recording<'a, S: ?Sized> {
    source: &'a mut S,
    step: &'a std::cell::Cell<Option<FindStep>>,
}

impl<S: PumpSource + ?Sized> PumpSource for Recording<'_, S> {
    fn view(&mut self, spec: &ViewSpec) -> Viewed {
        self.source.view(spec)
    }
    fn support(&mut self, axis: Axis, key: Key) -> Support {
        self.source.support(axis, key)
    }
    fn quick_filter(&mut self, axis: Axis) -> Option<TextSupport> {
        self.source.quick_filter(axis)
    }
    fn hide_support(&mut self, axis: Axis) -> bool {
        self.source.hide_support(axis)
    }
    fn hide_cap(&mut self, axis: Axis) -> Option<usize> {
        self.source.hide_cap(axis)
    }
    fn distinct(&mut self, axis: Axis, key: Key, query: &DistinctQuery) -> Option<Distinct> {
        self.source.distinct(axis, key, query)
    }
    fn locate(&mut self, axis: Axis, key: Key) -> Located {
        self.source.locate(axis, key)
    }
    fn find_support(&mut self) -> Option<TextSupport> {
        self.source.find_support()
    }
    fn find_next(&mut self, query: &FindQuery, from: Option<FindMatch>, direction: FindDirection) -> Option<FindStep> {
        let step = self.source.find_next(query, from, direction);
        self.step.set(step);
        step
    }
    fn ancestors(&mut self, axis: Axis, key: Key) -> Vec<Key> {
        self.source.ancestors(axis, key)
    }
    fn fits(&mut self, axis: Axis, key: Key) -> bool {
        self.source.fits(axis, key)
    }
    fn movable(&mut self, axis: Axis) -> Option<bool> {
        self.source.movable(axis)
    }
    fn move_items(&mut self, axis: Axis, keys: &[Key], to: Position) -> Result<Moved, String> {
        self.source.move_items(axis, keys, to)
    }
    fn row_actions(&mut self, row: Key) -> Vec<(String, Availability)> {
        self.source.row_actions(row)
    }
    fn row_subject(&mut self, row: Key) -> Option<String> {
        self.source.row_subject(row)
    }
    fn row_questions(&mut self, row: Key) -> Vec<(String, String)> {
        self.source.row_questions(row)
    }

    fn facet_routes(&mut self, row: Key) -> Vec<(String, FacetRoute)> {
        self.source.facet_routes(row)
    }
}

/// Where a cell's text sits across it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

/// A cell's text and how it aligns.
pub struct Cell {
    pub text: String,
    pub align: Align,
}

fn records_source(rows: &[Record]) -> MemorySource<Record> {
    MemorySource::<Record>::new(rows.len(), HEADERS.len())
        .i64_column(Key(0), |r| Some(r.id))
        .bytes_column(Key(1), |r| Some(Cow::Borrowed(r.name.as_bytes())))
        .f64_column(Key(2), |r| r.weight)
        .i64_column(Key(3), |r| Some(r.crew))
        .bytes_column(Key(4), |r| r.port.map(|p| Cow::Borrowed(p.as_bytes())))
        .date_column(Key(5), |r| r.shipped)
        // The quick filter searches the weight as drawn.
        .text_column(Key(2), |r| Some(r.weight.map_or("-".into(), |w| format!("{w:.1}").into())))
}

impl Table {
    fn new(kind: Kind, metrics: Metrics) -> Table {
        Table {
            kind,
            metrics,
            find: Find::default(),
            quick: None,
            menu: None,
            copied: None,
            note: None,
            revision: 0,
            due: None,
            selecting: Default::default(),
            acts: Default::default(),
            summary: Default::default(),
            row_runs: Default::default(),
            page: Default::default(),
        }
    }

    /// The table named `name` (one of [`NAMES`]) and a Grid set up for it,
    /// sized in `metrics`.
    pub fn open(name: &str, metrics: Metrics) -> Option<(Table, Grid)> {
        let line = metrics.line;
        let digit = metrics.digit;
        match name {
            "records" => {
                let rows: Vec<Record> = (0..RECORDS).map(Record::generate).collect();
                let source = records_source(&rows);
                let mut grid = new_grid(
                    AxisConfig::new(rows.len() as u64, line).header(line),
                    AxisConfig::new(HEADERS.len() as u64, 14.0 * digit).header(5.0 * digit).gap(1.0),
                );
                for axis in Axis::ALL {
                    grid.set_quick_filter_support(axis, source.quick_filter(axis));
                    grid.set_hide_support(axis, source.hide_support(axis));
                }
                grid.set_hide_cap(Axis::Rows, RECORD_HIDE_CAP);
                grid.set_find_support(source.find_support());
                for c in 0..HEADERS.len() as u64 {
                    grid.set_support(Axis::Rows, Key(c), source.support(Axis::Rows, Key(c)));
                }
                // The ids take no conditions.
                let id = source.support(Axis::Rows, Key(0)).with_text(None).with_one_of(false).with_compare(None);
                grid.set_support(Axis::Rows, Key(0), id);
                let kind = Kind::Records { rows, source: Box::new(source) };
                Some((Table::new(kind, metrics), grid))
            }
            "huge" => {
                let digits = HUGE_ROWS.to_string().len() as f32;
                let mut grid = new_grid(
                    AxisConfig::new(HUGE_ROWS, line).header(line),
                    AxisConfig::new(HUGE_COLS, (digits + 4.0) * digit).header((digits + 1.0) * digit).gap(1.0),
                );
                for c in 0..HUGE_COLS {
                    let none = Support::default().with_sort(false).with_text(None);
                    grid.set_support(Axis::Rows, Key(c), none);
                }
                let kind = Kind::Huge(Huge { rows: IdentitySource::new(HUGE_ROWS), cols: IdentitySource::new(HUGE_COLS) });
                Some((Table::new(kind, metrics), grid))
            }
            "live" => {
                let grid = new_grid(
                    AxisConfig::new(TICKERS as u64, line).header(line),
                    AxisConfig::new(TICKER_HEADERS.len() as u64, 12.0 * digit).header(5.0 * digit).gap(1.0),
                );
                Some((Table::new(Kind::Live(Live::new()), metrics), grid))
            }
            _ => None,
        }
    }

    /// A table of `header` and `rows` of plain text, its columns sized to
    /// their text and those `right` aligned to the right. It has no row
    /// numbers. Short rows read as empty cells.
    pub fn from_cells(header: Vec<String>, rows: Vec<Vec<String>>, right: Vec<bool>, metrics: Metrics) -> (Table, Grid) {
        let metrics = metrics.positive();
        let columns = header.len().max(rows.iter().map(Vec::len).max().unwrap_or(0));
        let mut source = MemorySource::<Vec<String>>::new(rows.len(), columns);
        for c in 0..columns {
            source = source.bytes_column(Key(c as u64), move |r: &Vec<String>| r.get(c).map(|t| Cow::Borrowed(t.as_bytes())));
        }
        let mut grid = new_grid(
            AxisConfig::new(rows.len() as u64, metrics.line).header(metrics.line),
            AxisConfig::new(columns as u64, 14.0 * metrics.digit).gap(1.0),
        );
        for c in 0..columns {
            let longest = std::iter::once(header.get(c)).chain(rows.iter().map(|r| r.get(c))).flatten().map(|t| t.chars().count()).max();
            // Characters, not columns: wide and combining characters make it
            // an approximation, near enough for a column's starting width.
            // Two digits of padding, as the View draws cells.
            let digits = (longest.unwrap_or(0) as f32 + 2.0).clamp(CELLS_MIN_DIGITS, CELLS_MAX_DIGITS);
            grid.set_size(Axis::Cols, Key(c as u64), digits * metrics.digit);
        }
        for axis in Axis::ALL {
            grid.set_quick_filter_support(axis, source.quick_filter(axis));
        }
        grid.set_find_support(source.find_support());
        for c in 0..columns as u64 {
            grid.set_support(Axis::Rows, Key(c), source.support(Axis::Rows, Key(c)));
        }
        let kind = Kind::Cells(Cells { header, rows, right, source: Box::new(source), feed: None });
        (Table::new(kind, metrics), grid)
    }

    /// The described table at `link` and an empty Grid for it, sized in
    /// `metrics`, its dates drawn `utc_offset` seconds east of UTC, and each
    /// run of a verb named by `random`. The host serves what it asks for
    /// ([`Reads`]), and draws a frame when something has come.
    pub fn open_described(link: &Link, metrics: Metrics, utc_offset: i32, random: Random) -> (Table, Grid) {
        let described = described::Described::open(link, utc_offset, random);
        let grid = match link.list {
            // A list's one column is as wide as the host makes it.
            Some(_) => new_grid(AxisConfig::new(0, LIST_LINES * metrics.line), AxisConfig::new(0, 40.0 * metrics.digit)),
            None => new_grid(
                AxisConfig::new(0, metrics.line).header(metrics.line),
                AxisConfig::new(0, 14.0 * metrics.digit).header(5.0 * metrics.digit).gap(1.0),
            ),
        };
        (Table::new(Kind::Described(Box::new(described)), metrics), grid)
    }

    /// Resizes `grid` for new `metrics`, as when the host's text size
    /// changes: rows and the column header band by the change in the line,
    /// columns and the row header band by the change in the digit, Size
    /// Overrides (a user's and a given table's) as well as defaults. The
    /// first row and column shown stay first.
    pub fn set_metrics(&mut self, grid: &mut Grid, metrics: Metrics) {
        let metrics = metrics.positive();
        let old = std::mem::replace(&mut self.metrics, metrics);
        // The Rows axis's header band is the column headers, a line high;
        // the Cols axis's is the row numbers, counted in digits.
        for (axis, scale) in [(Axis::Rows, metrics.line / old.line), (Axis::Cols, metrics.digit / old.digit)] {
            if scale == 1.0 {
                continue;
            }
            let overrides: Vec<_> = grid.size_overrides(axis).collect();
            for (key, size) in overrides {
                grid.set_size(axis, key, size * scale);
            }
            grid.set_default_size(axis, grid.default_size(axis) * scale);
            grid.set_header(axis, grid.header(axis) * scale);
        }
    }

    /// What the host shows about the table above it, if anything: a
    /// described table connecting, loading, retrying or failed, or partly
    /// shown; first, for a few seconds, a copy that failed.
    pub fn status(&self) -> Option<String> {
        if let Some(note) = &self.note {
            return Some(note.text.clone());
        }
        match &self.kind {
            Kind::Described(d) => d.status(),
            _ => None,
        }
    }

    /// The text of the last copy, to put on the clipboard: once, then `None`
    /// until the next.
    pub fn take_copy(&mut self) -> Option<String> {
        self.copied.take()
    }

    /// Narrows a described table by the variables its link names, as `value`
    /// gives what each holds; one that holds nothing narrows it by nothing.
    /// Before each [`Table::tick`]: with none changed it only compares.
    pub fn bind<'a>(&mut self, value: impl Fn(&str) -> Option<&'a str>) {
        if let Kind::Described(described) = &mut self.kind {
            described.bind(value);
        }
    }

    /// Advances the table's own clock to `now` (the host's, from any fixed
    /// start), and draws its dates as they read at `date`, telling `grid` what changed. Returns how long until it
    /// changes again by itself, or `None` if it never does.
    /// A described table takes in what came from its server.
    pub fn tick(&mut self, grid: &mut Grid, now: Duration, date: Timestamp) -> Option<Duration> {
        if self.due.is_some_and(|due| due <= now) {
            self.revision += 1;
            self.due = None;
        }
        let note = self.note.as_mut().and_then(|note| {
            let until = *note.until.get_or_insert(now + NOTE);
            until.checked_sub(now).filter(|left| !left.is_zero())
        });
        if note.is_none() {
            self.note = None;
        }
        let wake = self.tick_kind(grid, now, date);
        // A time already said stands: frames in between don't put it off.
        self.due = match (self.due, wake.map(|wake| now + wake)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match (note, wake) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Moves whenever a cell's or header's text may have changed since it
    /// last read the same: data came, an Effect was answered, or the table
    /// reached a time it said it would change by itself.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn tick_kind(&mut self, grid: &mut Grid, now: Duration, date: Timestamp) -> Option<Duration> {
        let live = match &mut self.kind {
            Kind::Live(live) => live,
            Kind::Described(d) => {
                // What came may change what matches: count again.
                let (wake, changed) = d.tick(grid, date);
                if changed {
                    self.find.count = None;
                    self.revision += 1;
                }
                return wake;
            }
            _ => return None,
        };
        // A first call, or one after a long gap (a hidden tab, a sleep),
        // starts the clock again rather than replaying every missed tick:
        // the values are random, so nothing shown depends on them.
        if live.next.is_zero() || now.saturating_sub(live.next) > CATCH_UP * TICK {
            live.next = now + TICK;
        }
        while live.next <= now {
            live.tick(grid);
            live.next += TICK;
            self.find.count = None;
            self.revision += 1;
        }
        Some(live.next - now)
    }

    /// Answers the Effects the source answers (View Specs, Locates, moves,
    /// find steps) and copies, and hands every other one to `pass_on`, in
    /// order. A Find Query that changes is kept for [`Table::find_count`]
    /// and [`Table::find_marks`], and passed on too. A copy's text waits
    /// for [`Table::take_copy`]; past binnacle's `COPY_LIMIT` cells nothing
    /// is copied, and the status line says so.
    pub fn pump(&mut self, grid: &mut Grid, mut pass_on: impl FnMut(Stamped)) {
        let find = &mut self.find;
        let quick = &mut self.quick;
        let mut copy = None;
        let mut invoked = Vec::new();
        let focused = &mut self.selecting.focused;
        let mut effects = 0u64;
        // The last step answered, unless a new query came after it.
        let step = std::cell::Cell::new(None);
        let mut seen = |_: &mut Grid, stamped: Stamped| {
            effects += 1;
            match &stamped.effect {
                // A View Spec can change which cells are shown: count again.
                Effect::ViewRequested { spec, .. } => {
                    find.count = None;
                    *quick = spec.rows.filter.quick.clone();
                }
                Effect::Locate { .. } | Effect::MoveRequested { .. } | Effect::FindStepRequested { .. } => {}
                Effect::CopyRequested { rows, cols, row_labels, .. } => {
                    // The last of a pump's copies stands, as the last the user asked for.
                    copy = Some(Copy { rows: rows.clone(), cols: cols.clone(), row_labels: *row_labels });
                }
                Effect::FindRequested { query } => {
                    *find = Find { query: query.clone(), step: None, count: None };
                    step.set(None);
                    pass_on(stamped);
                }
                Effect::FocusChanged { row, .. } => {
                    *focused = Some(*row);
                    pass_on(stamped);
                }
                // A verb runs here; the host sees every action run all the same.
                Effect::ActionInvoked { action, rows, values } => {
                    invoked.push((action.clone(), rows.clone(), values.clone()));
                    pass_on(stamped);
                }
                _ => pass_on(stamped),
            }
        };
        let recording = |source: &mut dyn PumpSource, grid: &mut Grid, seen: &mut dyn FnMut(&mut Grid, Stamped)| {
            pump(grid, &mut Recording { source, step: &step }, seen)
        };
        match &mut self.kind {
            Kind::Records { rows, source } => recording(&mut source.over(rows), grid, &mut seen),
            Kind::Cells(Cells { rows, source, .. }) => recording(&mut source.over(rows), grid, &mut seen),
            Kind::Huge(huge) => recording(huge, grid, &mut seen),
            Kind::Live(Live { rows, source, .. }) => recording(&mut source.over(rows), grid, &mut seen),
            Kind::Described(d) => {
                recording(&mut d.source, grid, &mut seen);
                for (action, rows, values) in &invoked {
                    self.selecting.acted = rows.last().copied();
                    d.invoke(grid, action, rows, values);
                }
                d.serve();
            }
        }
        // An answered Effect can change what the source holds (a move, a
        // verb run): the text is read again.
        if effects != 0 {
            self.revision += 1;
        }
        if let Some(step) = step.get() {
            self.find.step = Some(step);
        }
        if let Some(copy) = copy {
            self.copy(grid, &copy);
        }
    }

    fn copy(&mut self, grid: &Grid, copy: &Copy) {
        let Some(copied) = gather(&copy.rows, &copy.cols, copy.row_labels, |axis, run| self.window(axis, run)) else {
            let cells = count(&copy.rows).saturating_mul(count(&copy.cols));
            self.copied = None;
            self.note = Some(Note { text: format!("Too many cells to copy ({})", thousands(cells)), until: None });
            return;
        };
        self.copied = Some(copied.text(self, grid.applied_view().grouping.as_ref()));
        self.note = None;
    }

    /// Whether the rows' quick filter last asked for is the one `grid`
    /// applies: not when the source left it out (an invalid regex, say),
    /// keeping the one before.
    pub fn quick_filter_applied(&self, grid: &Grid) -> bool {
        grid.applied_view().rows.filter.quick == self.quick
    }

    /// Whether the host fits the columns to their first values shown: a
    /// described table's, which come with no widths, and the canned records
    /// standing in for one. The other canned tables size their own.
    pub fn fits_columns(&self) -> bool {
        matches!(self.kind, Kind::Described(_) | Kind::Records { .. })
    }

    /// Where the last find step landed among the matches of the Find Query
    /// in force, or `None` before a step since the query changed.
    pub fn find_stepped(&self) -> Option<Stepped> {
        self.find.step.as_ref().map(|s| Stepped { index: s.index, wrapped: s.wrapped })
    }

    /// How many cells match the Find Query in force, counted once until the
    /// query or the data changes; `None` while find is closed.
    pub fn find_count(&mut self) -> Option<FindCount> {
        let query = self.find.query.as_ref()?;
        if self.find.count.is_none() {
            self.find.count = Some(match &mut self.kind {
                Kind::Records { rows, source } => source.find_count(rows, query),
                Kind::Cells(Cells { rows, source, .. }) => source.find_count(rows, query),
                Kind::Live(Live { rows, source, .. }) => source.find_count(rows, query),
                Kind::Described(d) => d.source.find_count(query),
                Kind::Huge(_) => FindCount::default(),
            });
        }
        self.find.count
    }

    /// Which cells of the block `rows` by `cols` match the Find Query in
    /// force, row by row; all `false` while find is closed.
    pub fn find_marks(&mut self, rows: &[Key], cols: &[Key]) -> Vec<bool> {
        let Some(query) = &self.find.query else {
            return vec![false; rows.len() * cols.len()];
        };
        match &mut self.kind {
            Kind::Records { rows: data, source } => source.find_marks(data, rows, cols, query),
            Kind::Cells(Cells { rows: data, source, .. }) => source.find_marks(data, rows, cols, query),
            Kind::Live(Live { rows: data, source, .. }) => source.find_marks(data, rows, cols, query),
            Kind::Described(d) => d.source.find_marks(rows, cols, query),
            Kind::Huge(_) => vec![false; rows.len() * cols.len()],
        }
    }

    /// Starts `grid`'s frame for `viewport` and fills the Windows it asks for.
    pub fn fill(&mut self, grid: &mut Grid, viewport: Viewport) {
        for (axis, range) in grid.begin_frame(viewport) {
            let (keys, _) = self.window(axis, range.clone());
            grid.set_window(axis, range.start, &keys);
        }
    }

    /// The Keys of what `axis` shows at `range`, for a host that draws the
    /// rows itself.
    pub fn shown(&mut self, axis: Axis, range: Range<u64>) -> Vec<Key> {
        self.window(axis, range).0
    }

    /// The Keys at `range` on `axis`, and their outlines where it is grouped.
    fn window(&mut self, axis: Axis, range: Range<u64>) -> (Vec<Key>, Option<Vec<Outline>>) {
        match &mut self.kind {
            Kind::Records { source, .. } => (source.window(axis, range), None),
            Kind::Cells(cells) => (cells.source.window(axis, range), None),
            Kind::Huge(huge) => (huge.axis(axis).window(range), None),
            Kind::Live(live) => (live.source.window(axis, range), None),
            Kind::Described(d) => {
                let window = d.source.window(axis, range);
                (window.keys, window.outlines)
            }
        }
    }

    /// The cell at `row` and `col`, by their Keys.
    pub fn cell(&self, row: Key, col: Key) -> Cell {
        let mut text = String::new();
        let align = self.cell_into(row, col, &mut text);
        Cell { text, align }
    }

    /// Appends the text of the cell at `row` and `col` to `out`, as
    /// [`Table::cell`] has it, and returns how it aligns: a host's window
    /// reuses one buffer for every cell.
    pub fn cell_into(&self, row: Key, col: Key, out: &mut String) -> Align {
        // Writing to a String cannot fail.
        match &self.kind {
            Kind::Records { rows, .. } => {
                let Some(r) = rows.get(row.0 as usize) else {
                    return Align::Left;
                };
                match col.0 {
                    0 => {
                        let _ = write!(out, "{}", r.id);
                        Align::Right
                    }
                    1 => {
                        out.push_str(&r.name);
                        Align::Left
                    }
                    2 => {
                        match r.weight {
                            Some(w) => {
                                let _ = write!(out, "{w:.1}");
                            }
                            None => out.push('-'),
                        }
                        Align::Right
                    }
                    3 => {
                        let _ = write!(out, "{}", r.crew);
                        Align::Right
                    }
                    4 => {
                        out.push_str(r.port.unwrap_or_default());
                        Align::Left
                    }
                    _ => {
                        if let Some(d) = r.shipped {
                            let _ = write!(out, "{}", Scalar::Date(d));
                        }
                        Align::Left
                    }
                }
            }
            Kind::Cells(cells) => {
                if let Some(text) = cells.rows.get(row.0 as usize).and_then(|r| r.get(col.0 as usize)) {
                    out.push_str(text);
                }
                if cells.right.get(col.0 as usize) == Some(&true) {
                    Align::Right
                } else {
                    Align::Left
                }
            }
            Kind::Huge(_) => {
                let _ = write!(out, "r{}c{}", row.0, col.0);
                Align::Right
            }
            Kind::Described(d) => d.cell_into(row, col, out),
            Kind::Live(live) => {
                let Some(t) = live.rows.get(row.0 as usize) else {
                    return Align::Left;
                };
                match col.0 {
                    0 => {
                        out.push_str(&t.name);
                        Align::Left
                    }
                    1 => {
                        let _ = write!(out, "{:.2}", t.price);
                        Align::Right
                    }
                    _ => {
                        let _ = write!(out, "{:.0}%", t.load * 100.0);
                        Align::Right
                    }
                }
            }
        }
    }

    /// The header of the item with `key` at `position` on `axis`: a column's
    /// name, or a row's number.
    pub fn header(&self, axis: Axis, key: Key, position: u64) -> String {
        let mut text = String::new();
        self.header_into(axis, key, position, &mut text);
        text
    }

    /// Appends [`Table::header`]'s text to `out`.
    pub fn header_into(&self, axis: Axis, key: Key, position: u64, out: &mut String) {
        match (axis, &self.kind) {
            (_, Kind::Described(d)) => d.header_into(axis, key, position, out),
            (Axis::Cols, Kind::Cells(cells)) => out.push_str(cells.header.get(key.0 as usize).map_or("", String::as_str)),
            (Axis::Cols, Kind::Records { .. }) => out.push_str(HEADERS.get(key.0 as usize).copied().unwrap_or_default()),
            (Axis::Cols, Kind::Huge(_)) => {
                let _ = write!(out, "col {}", key.0);
            }
            (Axis::Cols, Kind::Live(_)) => out.push_str(TICKER_HEADERS.get(key.0 as usize).copied().unwrap_or_default()),
            (Axis::Rows, Kind::Huge(_)) => {
                let _ = write!(out, "{}", position.saturating_add(1));
            }
            (Axis::Rows, _) => {
                let _ = write!(out, "{}", key.0);
            }
        }
    }
}

impl Table {
    /// Every slot it has asked in, for a host that leaves it to close.
    pub fn slots(&self) -> Vec<Slot> {
        match &self.kind {
            Kind::Described(d) => d.feed.slots().collect(),
            _ => Vec::new(),
        }
    }
}

impl Reads for Table {
    fn poll_ask(&mut self) -> Option<(Slot, Ask)> {
        match &mut self.kind {
            Kind::Described(d) => d.feed.poll_ask(),
            _ => None,
        }
    }

    fn receive(&mut self, slot: Slot, came: Came) {
        if let Kind::Described(d) = &mut self.kind {
            d.feed.receive(slot, came);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::thousands;

    #[test]
    fn thousands_are_set_apart_by_commas() {
        let cases = [(0, "0"), (999, "999"), (1000, "1,000"), (123_456, "123,456"), (1_000_000, "1,000,000")];
        for (n, want) in cases {
            assert_eq!(thousands(n), want);
        }
        assert_eq!(thousands(u64::MAX), "18,446,744,073,709,551,615");
    }
}
