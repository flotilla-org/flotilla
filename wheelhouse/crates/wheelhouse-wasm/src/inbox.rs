//! The reader's inbox as a page draws it: wheelhouse-tables' list, with a
//! Grid that nothing draws but which keeps its view.
use std::time::Duration;

use binnacle_core::{Axis, Grid, Key, Viewport};
use binnacle_format::Timestamp;
use serde::Serialize;
use tsify::Tsify;
use wheelhouse_tables::{Act, FieldKind, Link, Metrics, Random, Table};

/// The most rows a page draws; the rest it counts.
const MOST: u64 = 200;
/// Any size: what is drawn is read from the table, not from the Grid.
const SHOWN: f32 = 400.0;

#[derive(Debug, Clone, PartialEq, Serialize, Tsify)]
pub struct InboxRow {
    pub key: String,
    /// What opens it.
    pub address: String,
    pub title: String,
    /// Its badges and its place.
    pub line: String,
    pub time: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Tsify)]
pub struct ActField {
    pub name: String,
    pub label: String,
    /// `text` (several lines), `line`, `number` or `choice`.
    pub kind: &'static str,
    pub required: bool,
    pub default: String,
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Tsify)]
pub struct InboxAct {
    /// What runs it.
    pub index: usize,
    /// Names it among its message's.
    pub verb: String,
    pub label: String,
    pub help: String,
    /// What to ask before it runs; empty for nothing.
    pub confirm: String,
    /// Why it can't run; empty when it can.
    pub unavailable: String,
    pub fields: Vec<ActField>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Tsify)]
pub struct InboxView {
    pub tabs: Vec<String>,
    pub tab: Option<usize>,
    /// What to say above the rows; empty for nothing.
    pub status: String,
    /// What to say in place of the rows; empty when there are some.
    pub empty: String,
    pub rows: Vec<InboxRow>,
    /// How many rows there are past those.
    pub more: usize,
}

pub struct Inbox {
    pub table: Table,
    grid: Grid,
    view: InboxView,
    /// The table's revision when the view was read; none once it may read
    /// otherwise for another reason.
    read: Option<u64>,
}

impl InboxAct {
    pub fn of(index: usize, act: &Act) -> InboxAct {
        let fields = (act.fields.iter()).map(|field| ActField {
            name: field.name.clone(),
            label: field.label.clone(),
            kind: match field.kind {
                FieldKind::Text => "text",
                FieldKind::Line => "line",
                FieldKind::Number => "number",
                FieldKind::Choice => "choice",
            },
            required: field.required,
            default: field.default.clone(),
            options: field.options.clone(),
        });
        InboxAct {
            index,
            verb: act.verb.clone(),
            label: act.label.clone(),
            help: act.help.clone(),
            confirm: act.confirm.clone(),
            unavailable: act.unavailable.clone(),
            fields: fields.collect(),
        }
    }
}

pub(crate) fn open(link: &Link, utc_offset: i32, random: Random) -> (Table, Grid) {
    Table::open_described(link, Metrics { line: 20.0, digit: 8.0 }, utc_offset, random)
}

/// Takes in what came for `table`, whose rows nothing draws.
pub(crate) fn draw(table: &mut Table, grid: &mut Grid, now: Duration, date: Timestamp) {
    table.pump(grid, |_| {});
    table.tick(grid, now, date);
    table.pump(grid, |_| {});
    table.fill(grid, Viewport::new(SHOWN, SHOWN));
    table.pump(grid, |_| {});
    table.poll_selection(grid);
}

/// Row `row`'s badges and place, and its time.
pub(crate) fn line(table: &Table, row: Key) -> (String, String) {
    let line = table.header(Axis::Rows, row, 0);
    let (place, time) = line.split_once('\t').unwrap_or((&line, ""));
    (place.to_owned(), time.to_owned())
}

impl Inbox {
    pub fn open(link: &Link, utc_offset: i32, random: Random) -> Inbox {
        let (table, grid) = open(link, utc_offset, random);
        Inbox { table, grid, view: InboxView::default(), read: None }
    }

    /// Draws a frame at `now`, at `date`, and gives the view where it reads
    /// otherwise than the last did.
    pub fn frame(&mut self, now: Duration, date: Timestamp) -> Option<InboxView> {
        let (table, grid) = (&mut self.table, &mut self.grid);
        draw(table, grid, now, date);
        if self.read == Some(table.revision()) {
            return None;
        }
        let view = self.read();
        self.read = Some(self.table.revision());
        (view != self.view).then(|| {
            self.view.clone_from(&view);
            view
        })
    }

    /// Something came, or the user did something: the view is read again.
    pub fn touch(&mut self) {
        self.read = None;
    }

    pub fn set_tab(&mut self, index: usize) {
        self.touch();
        self.table.set_tab(&mut self.grid, index);
    }

    fn read(&mut self) -> InboxView {
        let (table, grid) = (&mut self.table, &mut self.grid);
        let caption = table.shown(Axis::Cols, 0..1).first().copied();
        let rows: Vec<InboxRow> = (table.shown(Axis::Rows, 0..MOST).iter())
            .map(|&row| {
                let (line, time) = line(table, row);
                InboxRow {
                    key: row.0.to_string(),
                    address: table.address(row).unwrap_or_default().to_owned(),
                    title: caption.map(|col| table.cell(row, col).text).unwrap_or_default(),
                    line,
                    time,
                }
            })
            .collect();
        let status = table.status().unwrap_or_default();
        InboxView {
            tabs: table.as_list().map(|list| list.tabs.iter().map(|tab| tab.label.clone()).collect()).unwrap_or_default(),
            tab: table.tab(grid),
            // An empty list has nothing to say until it is known to be one.
            empty: if status.is_empty() { table.empty_message(grid).to_owned() } else { String::new() },
            status,
            more: table.shown(Axis::Rows, MOST..u64::MAX).len(),
            rows,
        }
    }
}
