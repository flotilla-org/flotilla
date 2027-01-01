use cleat_protocol::{
    image_delivery::{Image, RenderBundle},
    packet::RenderPacket,
    provider::{TerminalCellWidth, TerminalCursor, TerminalCursorStyle, TerminalRenderCell, TerminalRenderRow, TerminalRenderUpdate},
    render_cache::PacketRenderCache,
    vt::TerminalModeState,
};

/// Marks a cell that is a piece of an image. The image's placement draws it.
const KITTY_PLACEHOLDER: u32 = 0x10eeee;

pub(crate) fn is_spacer(cell: &TerminalRenderCell) -> bool {
    matches!(cell.style.width, TerminalCellWidth::SpacerHead | TerminalCellWidth::SpacerTail)
}

pub(crate) fn is_placeholder(cell: &TerminalRenderCell) -> bool {
    cell.graphemes.first() == Some(&KITTY_PLACEHOLDER)
}

pub(crate) fn push_text(cell: &TerminalRenderCell, text: &mut String) {
    text.extend(cell.graphemes.iter().filter_map(|scalar| char::from_u32(*scalar)));
}

/// The session's screen as last sent.
#[derive(Debug, Default)]
pub(crate) struct Screen {
    cache: PacketRenderCache,
    generation: u64,
}

impl Screen {
    /// Take a frame, and say whether it can look any different.
    pub fn show(&mut self, mut bundle: RenderBundle) -> bool {
        // A session's own generations can start again; these only go up.
        self.generation += 1;
        bundle.packet.update.render_generation = self.generation;
        let (after, before) = (&bundle.packet, self.packet());
        let looks_different = !after.update.ops.is_empty()
            || before.is_none_or(|before| {
                before.update.cursor != after.update.cursor
                    || (before.update.cols, before.update.rows) != (after.update.cols, after.update.rows)
                    || before.update.image_placements != after.update.image_placements
            });
        self.cache.store(bundle);
        looks_different
    }

    /// Goes up with every frame.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn row_changed(&self, row: usize, generation: u64) -> bool {
        self.cache.row_changed(row, generation)
    }

    pub fn packet(&self) -> Option<&RenderPacket> {
        self.cache.latest().map(|bundle| &bundle.packet)
    }

    pub fn update(&self) -> Option<&TerminalRenderUpdate> {
        self.packet().map(|packet| &packet.update)
    }

    pub fn images(&self) -> &[Image] {
        self.cache.latest().map_or(&[], |bundle| &bundle.images)
    }

    pub fn cols(&self) -> usize {
        self.update().map_or(0, |update| usize::from(update.cols))
    }

    pub fn rows(&self) -> &[TerminalRenderRow] {
        self.cache.rows()
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&TerminalRenderCell> {
        self.rows().get(row)?.cells.get(col).filter(|_| col < self.cols())
    }

    pub fn modes(&self) -> TerminalModeState {
        self.update().map(|update| update.terminal_modes).unwrap_or_default()
    }

    /// The cursor, if it is on the screen, and how many cells it covers.
    pub fn cursor(&self) -> Option<(TerminalCursor, usize)> {
        let cursor = self.update()?.cursor;
        let cell = self.cell(usize::from(cursor.row), usize::from(cursor.col)).filter(|_| cursor.visible)?;
        let wide = cell.style.width == TerminalCellWidth::Wide && !cursor.wide_tail;
        Some((cursor, if wide { 2.min(self.cols() - usize::from(cursor.col)) } else { 1 }))
    }

    /// The columns of `row` that a block cursor fills.
    pub fn filled(&self, row: usize) -> std::ops::Range<usize> {
        match self.cursor() {
            Some((cursor, columns)) if cursor.style == TerminalCursorStyle::Block && usize::from(cursor.row) == row => {
                let col = usize::from(cursor.col);
                col..col + columns
            }
            _ => 0..0,
        }
    }

    /// A row as someone would read it.
    pub fn text(&self, row: usize) -> String {
        let mut text = String::new();
        for cell in self.rows().get(row).into_iter().flat_map(|row| &row.cells) {
            match cell {
                cell if is_spacer(cell) => {}
                cell if cell.graphemes.is_empty() || is_placeholder(cell) => text.push(' '),
                cell => push_text(cell, &mut text),
            }
        }
        text.truncate(text.trim_end().len());
        text
    }
}
