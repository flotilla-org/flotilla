//! What a table has selected, for a View that follows it
//! (docs/core/sidebar-design/following-panels.md): the focused row, as an
//! item with a title and what it is about.
use std::fmt::Write;

use binnacle_core::{Axis, Grid, Key, Located, ParamValue};
use binnacle_memory::PumpSource;

use crate::subjects::compared;
use crate::{Kind, Table};

/// A row as an item of a selection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Item {
    /// Its subject's address, or its table's name and its Key without one.
    pub address: String,
    pub title: String,
    /// The subjects it is about, kind then address, the best to show first.
    pub about: Vec<(String, String)>,
    /// What it says, else its fields, as Markdown.
    pub text: String,
}

/// Whether the rows are those of the tab last chosen: until they are, the
/// item stays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Narrowing {
    #[default]
    Done,
    /// Its rows have not been asked for.
    Chosen,
    Loading,
}

/// A selection as last reported.
#[derive(Debug, Default)]
pub(crate) struct Selecting {
    /// The row focus is on, as the Grid last said.
    pub(crate) focused: Option<Key>,
    row: Option<Key>,
    item: Item,
    revision: u64,
    /// Where focus fell when the row left by another's doing: the item stays
    /// until focus moves on from there, so nothing typed for it is taken
    /// away.
    fell_to: Option<Key>,
    /// The row a verb was run on here, or that was left for the one focus fell
    /// to: once it is gone, the next is taken up.
    pub(crate) acted: Option<Key>,
    /// The item to select once its row is held.
    wanted: Option<String>,
    pub(crate) narrowing: Narrowing,
}

impl Table {
    /// Selects the row of `address`, now or when it comes. A choice made
    /// meanwhile stands.
    pub fn select(&mut self, address: &str) {
        self.selecting.wanted = Some(address.to_owned());
        self.selecting.revision = u64::MAX;
    }

    /// The user chose the focused row, though focus was on it already.
    pub fn choose(&mut self) {
        if self.selecting.fell_to.take().is_some() {
            self.selecting.acted = self.selecting.row;
            self.selecting.revision = u64::MAX;
        }
        self.selecting.wanted = None;
    }

    /// Whether what is selected changed since the last call: after each
    /// frame. While nothing did, it compares two numbers.
    pub fn poll_selection(&mut self, grid: &mut Grid) -> bool {
        let at = self.selecting.fell_to.or(self.selecting.row);
        if self.selecting.revision == self.revision && at == self.selecting.focused && self.selecting.narrowing == Narrowing::Done {
            return false;
        }
        self.selecting.revision = self.revision;
        let synced = matches!(&self.kind, Kind::Described(d) if d.source.status().synced);
        if self.selecting.narrowing == Narrowing::Chosen && !synced {
            self.selecting.narrowing = Narrowing::Loading;
        }
        // They can all come between two calls.
        let left = self.selecting.row.filter(|&row| !self.shows(row));
        let loaded = synced && (self.selecting.narrowing == Narrowing::Loading || left.is_some());
        // The item's row is back, and focus is where it fell, or falling: only
        // the user moves on from the item.
        let fell = self.selecting.fell_to.filter(|&at| self.selecting.focused == Some(at) || !self.shows(at));
        let back = self.selecting.row.filter(|_| left.is_none() && fell.is_some());
        let wanted = self.selecting.wanted.as_deref().and_then(|address| self.row_of(address));
        if wanted.is_some() {
            self.selecting.wanted = None;
        }
        if let Some(row) = wanted.or(back) {
            if let Some(&col) = self.window(Axis::Cols, 0..1).0.first() {
                grid.set_focus(row, col);
                self.selecting.focused = Some(row);
            }
        }
        let focused = self.selecting.focused.filter(|&row| self.shows(row));
        if let Some(left) = left {
            let narrowed = self.selecting.narrowing != Narrowing::Done;
            if narrowed && !loaded {
                return false;
            }
            // A row the chosen tab leaves out was left by the user.
            let acted = narrowed || self.selecting.acted == Some(left);
            // Focus falls to the row now in its place, or the last, once the
            // Grid has read which that is.
            if focused.is_none() && !(acted && self.is_empty()) {
                return false;
            }
            if !acted && (self.selecting.fell_to.is_none() || fell.is_some()) {
                self.selecting.fell_to = focused;
                return false;
            }
        }
        self.selecting.fell_to = None;
        if loaded {
            self.selecting.narrowing = Narrowing::Done;
        }
        let mut item = std::mem::take(&mut self.selecting.item);
        let before = self.selecting.row.map(|_| item.clone());
        if let Some(row) = focused {
            self.read_item(row, &mut item);
        }
        let changed = before.as_ref() != focused.map(|_| &item);
        self.selecting.item = item;
        self.selecting.row = focused;
        if changed {
            self.selecting.acted = None;
        }
        changed
    }

    /// The item selected, as [`Table::poll_selection`] last had it.
    pub fn selected(&self) -> Option<&Item> {
        self.selecting.row.map(|_| &self.selecting.item)
    }

    /// The selected item's row.
    pub fn selected_row(&self) -> Option<Key> {
        self.selecting.row
    }

    /// The selected row's value in `field`; none where it is empty, or no such
    /// field is served.
    pub fn selected_field(&self, field: &str) -> Option<String> {
        let (Some(row), Kind::Described(d)) = (self.selecting.row, &self.kind) else { return None };
        compared(d.source.cell(row, d.source.column_key(field)?)?)
    }

    /// The address of row `row`'s subject, if it has one.
    pub fn address(&self, row: Key) -> Option<&str> {
        match &self.kind {
            Kind::Described(d) => d.source.row_subject(row),
            _ => None,
        }
    }

    /// Runs `verb` on the selected item with `values`: whether its server
    /// offers it.
    pub fn act(&mut self, verb: &str, values: &[(String, ParamValue)], grid: &mut Grid) -> bool {
        let (Some(row), Kind::Described(d)) = (self.selecting.row, &mut self.kind) else { return false };
        let ran = d.invoke(grid, verb, &[row], values);
        if ran {
            self.selecting.acted = Some(row);
        }
        ran
    }

    /// The selected row left and focus has not said where it fell: the next
    /// pump does.
    pub fn settling(&mut self) -> bool {
        !self.is_empty() && self.selecting.focused.is_some_and(|row| !self.shows(row))
    }

    pub(crate) fn is_empty(&mut self) -> bool {
        matches!(&mut self.kind, Kind::Described(d) if d.source.count(Axis::Rows) == 0)
    }

    /// Whether row `row` is held and no filter hides it.
    fn shows(&mut self, row: Key) -> bool {
        match &mut self.kind {
            Kind::Described(d) => matches!(d.source.locate(Axis::Rows, row), Located::Found(_)),
            _ => self.holds(row),
        }
    }

    pub(crate) fn holds(&self, row: Key) -> bool {
        match &self.kind {
            Kind::Described(d) => d.source.row_keys().contains(&row),
            Kind::Records { rows, .. } => (row.0 as usize) < rows.len(),
            Kind::Cells(cells) => (row.0 as usize) < cells.rows.len(),
            Kind::Live(live) => (row.0 as usize) < live.rows.len(),
            Kind::Huge(_) => true,
        }
    }

    pub(crate) fn row_of(&self, address: &str) -> Option<Key> {
        match &self.kind {
            Kind::Described(d) => d.source.row_keys().iter().copied().find(|&row| d.source.row_subject(row) == Some(address)),
            _ => address.strip_prefix("row:")?.parse().ok().map(Key).filter(|&row| self.holds(row)),
        }
    }

    fn read_item(&mut self, row: Key, item: &mut Item) {
        item.address.clear();
        item.title.clear();
        item.about.clear();
        item.text.clear();
        if let Kind::Described(d) = &self.kind {
            d.read_item(row, item);
        }
        if item.address.is_empty() {
            let _ = write!(item.address, "row:{}", row.0);
        }
        // A given table's rows say what they are in their cells alone.
        let cols = match &self.kind {
            Kind::Described(_) => return,
            Kind::Huge(_) => 0..1,
            _ => 0..16,
        };
        for (position, col) in cols.clone().zip(self.window(Axis::Cols, cols).0) {
            let value = self.cell(row, col).text;
            if item.title.is_empty() {
                item.title.push_str(&value);
            }
            let name = self.header(Axis::Cols, col, position);
            field(&name, &value, &mut item.text);
        }
    }
}

/// One field of an item's text: a line for a short value, a paragraph of its
/// own for one that runs over lines.
pub(crate) fn field(name: &str, value: &str, out: &mut String) {
    if value.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str("**");
    escape(name, out);
    out.push_str("** ");
    escape(value, out);
}

/// `text` as Markdown that reads as it is.
pub(crate) fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
}
