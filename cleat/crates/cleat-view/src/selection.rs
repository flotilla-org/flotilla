use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};

use cleat_protocol::provider::TerminalCellWidth;

use crate::screen::{is_placeholder, is_spacer, push_text, Screen};

/// A cell, by row then column.
pub(crate) type Place = (usize, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub mark: Place,
    pub cursor: Place,
    pub rectangular: bool,
}

impl Selection {
    pub fn all(screen: &Screen) -> Option<Self> {
        let last = (screen.rows().len().checked_sub(1)?, screen.cols().checked_sub(1)?);
        Some(Self { mark: (0, 0), cursor: last, rectangular: false })
    }

    pub fn rows(&self) -> Range<usize> {
        self.mark.0.min(self.cursor.0)..self.mark.0.max(self.cursor.0) + 1
    }

    /// The columns of `row` that are selected: what is drawn and what is
    /// copied are the same.
    pub fn columns(&self, screen: &Screen, row: usize) -> Range<usize> {
        if !self.rows().contains(&row) || row >= screen.rows().len() {
            return 0..0;
        }
        let (first, last) = (self.mark.min(self.cursor), self.mark.max(self.cursor));
        let (from, to) = if self.rectangular {
            (self.mark.1.min(self.cursor.1), self.mark.1.max(self.cursor.1) + 1)
        } else {
            (if row == first.0 { first.1 } else { 0 }, if row == last.0 { last.1 + 1 } else { screen.cols() })
        };
        from.min(screen.cols())..to.min(screen.cols())
    }

    /// A rectangle keeps its padding and its rows. Otherwise rows that the
    /// terminal wrapped are one line, and a line ends at its last text.
    pub fn text(&self, screen: &Screen) -> String {
        let mut text = String::new();
        let mut line = String::new();
        let rows = self.rows().start..self.rows().end.min(screen.rows().len());
        for row in rows.clone() {
            self.push_row(screen, row, &mut line);
            let last = row + 1 == rows.end;
            if !last && !self.rectangular && screen.rows()[row].wrap && screen.rows()[row + 1].wrap_continuation {
                continue;
            }
            text.push_str(if self.rectangular { &line } else { line.trim_end_matches([' ', '\t']) });
            if !last {
                text.push('\n');
            }
            line.clear();
        }
        text
    }

    fn push_row(&self, screen: &Screen, row: usize, line: &mut String) {
        let columns = self.columns(screen, row);
        let mut covered = false;
        for col in columns.clone() {
            let Some(cell) = screen.cell(row, col) else { break };
            if std::mem::take(&mut covered) {
                continue;
            }
            let nothing = is_spacer(cell) || is_placeholder(cell);
            if nothing && !self.rectangular {
                continue;
            }
            // A rectangle has no half of a wide character, only its space.
            let wide = cell.style.width == TerminalCellWidth::Wide && self.rectangular;
            let whole = !wide || col + 1 < columns.end;
            covered = wide && whole;
            if nothing || cell.graphemes.is_empty() || !whole {
                line.push_str(if covered { "  " } else { " " });
            } else {
                push_text(cell, line);
            }
        }
    }

    /// What is selected and where the view of it is. A selection ends when a
    /// frame changes this; new colours or a moved cursor do not.
    pub fn fingerprint(&self, screen: &Screen) -> u64 {
        let mut hasher = DefaultHasher::new();
        if let Some(update) = screen.update() {
            (update.cols, update.rows, update.scrollback_offset_rows, update.scrollbar.viewport_top_row).hash(&mut hasher);
            (update.viewport_kind as u8, update.terminal_modes.active_alternate_screen).hash(&mut hasher);
        }
        for row in self.rows() {
            let columns = self.columns(screen, row);
            // A tail at the left edge belongs to the character before it.
            for col in columns.start.saturating_sub(1)..columns.end {
                let cell = screen.cell(row, col);
                if col >= columns.start || screen.cell(row, col + 1).is_some_and(|next| next.style.width == TerminalCellWidth::SpacerTail) {
                    cell.map(|cell| (&cell.graphemes, cell.style.width as u8)).hash(&mut hasher);
                }
            }
        }
        hasher.finish()
    }
}
