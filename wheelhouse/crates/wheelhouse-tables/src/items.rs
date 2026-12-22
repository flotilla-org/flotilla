//! A table of an Item Source's items, a row each, kept by the source's
//! deltas: the debug table of workspace subjects (wheelhouse#975).

use binnacle_core::{Grid, Value};
use binnacle_group::items::{apply, Attribute, Delta, Description, Item, ItemSource, Version};

use crate::{Kind, Metrics, Table};

/// The items a table shows and the version they are at.
#[derive(Default)]
pub(crate) struct Feed {
    items: Vec<Item>,
    since: Option<Version>,
    deltas: Vec<Delta>,
}

/// An item's values in a field as a cell shows them.
fn text(values: &[Value]) -> String {
    let mut text = String::new();
    for value in values {
        if let Value::Text(t) = value {
            if !text.is_empty() {
                text.push_str(", ");
            }
            text.push_str(t);
        }
    }
    text
}

impl Table {
    /// An empty table of the items of a source described by `description`,
    /// a column per field; [`Table::sync_items`] fills it.
    pub fn from_items(description: &Description, metrics: Metrics) -> (Table, Grid) {
        let header = description.fields.iter().map(|f| f.name.clone()).collect();
        let right = description.fields.iter().map(|f| f.attribute == Attribute::Continuous).collect();
        let (mut table, grid) = Table::from_cells(header, Vec::new(), right, metrics);
        if let Kind::Cells(cells) = &mut table.kind {
            cells.feed = Some(Feed::default());
        }
        (table, grid)
    }

    /// Brings an items table up to `source`: its deltas since the last
    /// sync, or a snapshot at first or when they no longer reach back.
    /// Returns whether anything changed; with nothing, it reads and
    /// allocates nothing.
    pub fn sync_items(&mut self, grid: &mut Grid, source: &impl ItemSource) -> bool {
        let Kind::Cells(cells) = &mut self.kind else {
            return false;
        };
        let Some(feed) = cells.feed.as_mut() else {
            return false;
        };
        match feed.since.and_then(|since| source.deltas(since, &mut feed.deltas)) {
            Some(now) if feed.deltas.is_empty() => {
                feed.since = Some(now);
                return false;
            }
            Some(now) => {
                apply(&mut feed.items, &feed.deltas);
                feed.since = Some(now);
            }
            None => feed.since = Some(source.snapshot(&mut feed.items)),
        }
        cells.rows.clear();
        cells.rows.extend(feed.items.iter().map(|item| item.values.iter().map(|values| text(values)).collect()));
        for (axis, notice) in cells.source.replaced(&cells.rows, None) {
            grid.notify(axis, notice);
        }
        self.revision += 1;
        true
    }
}
