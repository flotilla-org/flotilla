//! A list in a few lines, for a sidebar
//! (docs/core/sidebar-design/inbox.md): how many rows it has, and what the
//! first ones say.
use binnacle_core::Axis;

use crate::{Kind, Table};

/// A row as one line: its subject's address, and its `caption`, as the list shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub address: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub(crate) struct Lines {
    of: Option<(u64, usize, u64)>,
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

    /// The first rows, as many as `room` lines hold: when there are more than that, the last line
    /// is left to say how many. Read again only when the table or `room` changed.
    pub fn lines(&mut self, room: usize) -> &[Line] {
        let total = self.total();
        let of = Some((self.revision, room, total));
        if self.summary.of != of {
            let most = if total > room as u64 { room.saturating_sub(1) } else { room };
            let mut summary = std::mem::take(&mut self.summary);
            let (rows, _) = self.window(Axis::Rows, 0..most as u64);
            summary.lines.resize_with(rows.len(), Line::default);
            if let Kind::Described(d) = &self.kind {
                for (line, &row) in summary.lines.iter_mut().zip(rows.iter()) {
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
        &self.summary.lines
    }
}
