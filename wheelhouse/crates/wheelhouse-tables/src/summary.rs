//! A list in a few lines, for a sidebar
//! (docs/core/sidebar-design/inbox.md): how many rows it has, and what those
//! in view say.
use std::ops::Range;

use binnacle_core::{Axis, Key};

use crate::{Kind, Table};

/// A row as one line: its subject's kind and address, and its `caption`, as the list shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub(crate) row: Option<Key>,
    pub kind: String,
    pub address: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub(crate) struct Lines {
    of: Option<(u64, Range<u64>)>,
    lines: Vec<Line>,
}

impl Table {
    /// How many rows the server says there are, held here or not.
    pub fn total(&self) -> u64 {
        match &self.kind {
            Kind::Described(d) => d.source.status().count.map_or(d.source.row_count() as u64, |(count, _)| count),
            _ => 0,
        }
    }

    /// The rows [`Table::lines`] last read.
    pub fn lines_read(&self) -> &[Line] {
        &self.summary.lines
    }

    /// The rows at `range`, fewer where they end before it does. Read again only when the table or
    /// `range` changed.
    pub fn lines(&mut self, range: Range<u64>) -> &[Line] {
        let of = Some((self.revision, range.clone()));
        if self.summary.of != of {
            let mut summary = std::mem::take(&mut self.summary);
            let (rows, _) = self.window(Axis::Rows, range);
            summary.lines.resize_with(rows.len(), Line::default);
            if let Kind::Described(d) = &self.kind {
                for (line, &row) in summary.lines.iter_mut().zip(rows.iter()) {
                    line.row = Some(row);
                    line.kind.clear();
                    line.kind.push_str(d.source.row_subject_kind(row).unwrap_or_default());
                    line.address.clear();
                    line.address.push_str(d.source.row_subject(row).unwrap_or_default());
                    line.text.clear();
                    if let Some(caption) = d.with_role("caption").next() {
                        d.cell_into(row, caption.key(), &mut line.text);
                    }
                }
            }
            summary.of = of;
            self.summary = summary;
        }
        self.lines_read()
    }
}
