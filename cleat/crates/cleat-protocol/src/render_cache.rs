//! The latest render of one live stream, kept as whole rows so a consumer
//! that is behind can catch up with one coalesced update. The daemon keeps one
//! per session for its channels; a views client keeps one per attachment for
//! its live views.
use std::hash::{BuildHasher, Hash, Hasher, RandomState};

use crate::{
    image_delivery::RenderBundle,
    provider::{DirtyState, RowCells, TerminalRenderRow, TerminalRenderUpdate, TerminalRenderUpdateOp, TerminalRenderUpdateOpKind as Kind},
};

#[derive(Debug, Default)]
pub struct PacketRenderCache {
    latest: Option<RenderBundle>,
    /// Daemon: the last view given a history capture, for round-robin fairness.
    pub history_cursor: u128,
    rows: Vec<TerminalRenderRow>,
    row_generations: Vec<u64>,
    reset_generation: u64,
}

impl PacketRenderCache {
    pub fn store(&mut self, mut bundle: RenderBundle) {
        let update = &mut bundle.packet.update;
        let generation = update.render_generation;
        if self.latest.as_ref().is_none_or(|previous| {
            let previous = &previous.packet.update;
            previous.cols != update.cols
                || previous.rows != update.rows
                || previous.terminal_modes.active_alternate_screen != update.terminal_modes.active_alternate_screen
        }) {
            let blank: RowCells = vec![Default::default(); update.cols as usize].into();
            self.rows = (0..update.rows)
                .map(|row| TerminalRenderRow { row, col_count: update.cols, cells: blank.clone(), ..Default::default() })
                .collect();
            self.row_generations = vec![generation; update.rows as usize];
            self.reset_generation = generation;
        }
        for op in std::mem::take(&mut update.ops) {
            if op.kind == Kind::FullVisibleReplace {
                self.reset_generation = generation;
            }
            if op.kind == Kind::ScrollCopy {
                // Snapshot before copying so overlapping scrolls are lossless.
                // Decoded ops are untrusted: rows past the grid are skipped.
                let copied: Vec<_> =
                    (0..op.row_count).filter_map(|offset| self.rows.get(usize::from(op.src_row) + usize::from(offset)).cloned()).collect();
                for (offset, mut row) in copied.into_iter().enumerate() {
                    let index = usize::from(op.dst_row) + offset;
                    if let Some(target) = self.rows.get_mut(index) {
                        row.row = index as u16;
                        *target = row;
                        self.row_generations[index] = generation;
                    }
                }
            } else {
                for row in op.rows {
                    let index = usize::from(row.row);
                    if let Some(target) = self.rows.get_mut(index) {
                        *target = row;
                        self.row_generations[index] = generation;
                    }
                }
            }
        }
        self.latest = Some(bundle);
    }

    pub fn since(&self, generation: u64) -> Option<RenderBundle> {
        let mut bundle = self.latest.clone()?;
        let update = &mut bundle.packet.update;
        if generation < self.reset_generation {
            update.dirty = DirtyState::Full;
            update.ops.push(TerminalRenderUpdateOp {
                kind: Kind::FullVisibleReplace,
                row_count: update.rows,
                col_count: update.cols,
                rows: self.rows.clone(),
                ..Default::default()
            });
        } else {
            update.ops = self
                .rows
                .iter()
                .zip(&self.row_generations)
                .filter(|(_, changed)| **changed > generation)
                .map(|(row, _)| TerminalRenderUpdateOp {
                    kind: Kind::RowReplace,
                    first_row: row.row,
                    row_count: 1,
                    col_count: update.cols,
                    rows: vec![row.clone()],
                    ..Default::default()
                })
                .collect();
            // A newer frame without rows changed something else, such as an image.
            update.dirty = if update.render_generation <= generation { DirtyState::Clean } else { DirtyState::Partial };
        }
        Some(bundle)
    }

    pub fn latest_generation(&self) -> Option<u64> {
        self.latest.as_ref().map(|update| update.packet.update.render_generation)
    }

    pub fn latest(&self) -> Option<&RenderBundle> {
        self.latest.as_ref()
    }

    /// The grid as it now is, by row.
    pub fn rows(&self) -> &[TerminalRenderRow] {
        &self.rows
    }

    /// Whether a row has been written since `generation`.
    pub fn row_changed(&self, row: usize, generation: u64) -> bool {
        self.row_generations.get(row).is_some_and(|changed| *changed > generation)
    }

    /// Whether catching up from `generation` replaces the whole visible grid.
    pub fn full_since(&self, generation: u64) -> bool {
        generation < self.reset_generation
    }
}

/// What the reader of one stream has on its screen: each row by its content,
/// so that one that only moved need not be sent again.
#[derive(Debug, Default)]
pub struct Shown {
    hasher: RandomState,
    /// Columns, rows, and whether it is the alternate screen. A reader starts
    /// from nothing when one of them changes.
    grid: (u16, u16, bool),
    rows: Vec<(RowCells, u64)>,
}

impl Shown {
    /// Cut `update`, which has every row, down to what takes the reader there
    /// from what it has.
    pub fn bring_to(&mut self, update: &mut TerminalRenderUpdate) {
        let grid = (update.cols, update.rows, update.terminal_modes.active_alternate_screen);
        let rows = match &mut update.ops[..] {
            [op] if op.kind == Kind::FullVisibleReplace && op.rows.len() == usize::from(update.rows) => std::mem::take(&mut op.rows),
            _ => {
                // Not every row: whatever comes next has to be whole.
                self.rows.clear();
                return;
            }
        };
        let now: Vec<_> = rows.iter().enumerate().map(|(at, row)| (row.cells.clone(), self.content(at, row))).collect();
        let had = std::mem::replace(&mut self.rows, now);
        if std::mem::replace(&mut self.grid, grid) != grid || had.len() != rows.len() {
            update.ops[0].rows = rows;
            return;
        }
        let wanted: Vec<u64> = self.rows.iter().map(|(_, content)| *content).collect();
        let mut screen: Vec<u64> = had.into_iter().map(|(_, content)| content).collect();
        update.ops.clear();
        for (src_row, dst_row, row_count) in moves(&screen, &wanted) {
            let copied = screen[src_row..src_row + row_count].to_vec();
            screen[dst_row..dst_row + row_count].copy_from_slice(&copied);
            update.ops.push(TerminalRenderUpdateOp {
                kind: Kind::ScrollCopy,
                src_row: src_row as u16,
                dst_row: dst_row as u16,
                row_count: row_count as u16,
                col_count: update.cols,
                ..Default::default()
            });
        }
        let replaced = rows.into_iter().zip(screen.iter().zip(&wanted)).filter(|(_, (has, wants))| has != wants);
        update.ops.extend(replaced.map(|(row, _)| TerminalRenderUpdateOp {
            kind: Kind::RowReplace,
            first_row: row.row,
            row_count: 1,
            col_count: update.cols,
            rows: vec![row],
            ..Default::default()
        }));
        update.dirty = DirtyState::Partial;
    }

    fn content(&self, at: usize, row: &TerminalRenderRow) -> u64 {
        let mut hasher = self.hasher.build_hasher();
        let cells = match self.rows.get(at) {
            Some((cells, content)) if cells.shared_with(&row.cells) => return *content,
            _ => &*row.cells,
        };
        cells.hash(&mut hasher);
        let bits =
            [row.wrap, row.wrap_continuation, row.has_graphemes, row.has_styling, row.has_hyperlink, row.has_kitty_virtual_placeholder];
        (bits, row.semantic_prompt).hash(&mut hasher);
        hasher.finish()
    }
}

/// The copies (from, to, how many) by the one distance that saves the most
/// rows, in an order in which none reads what another has written.
fn moves(screen: &[u64], wanted: &[u64]) -> Vec<(usize, usize, usize)> {
    let count = screen.len() as isize;
    let fits = |distance: isize, to: isize| {
        let from = to + distance;
        (0..count).contains(&from) && screen[from as usize] == wanted[to as usize]
    };
    let changed: Vec<isize> = (0..count).filter(|at| !fits(0, *at)).collect();
    let mut best = (0, 0);
    for distance in (1 - count..count).filter(|distance| *distance != 0) {
        let saved = changed.iter().filter(|to| fits(distance, **to)).count();
        // Of two that save as much, the shorter: the text went that way.
        if saved > best.0 || saved == best.0 && distance.abs() < isize::abs(best.1) {
            best = (saved, distance);
        }
    }
    let (saved, distance) = best;
    if saved == 0 {
        return Vec::new();
    }
    let mut copies: Vec<(usize, usize, usize)> = Vec::new();
    let mut useful = false;
    for to in 0..=count {
        let continues = to < count && fits(distance, to);
        match copies.last_mut() {
            Some((_, start, len)) if *start + *len == to as usize && continues => *len += 1,
            _ if continues => {
                if !useful {
                    copies.pop();
                }
                useful = false;
                copies.push(((to + distance) as usize, to as usize, 1));
            }
            _ => {}
        }
        useful |= continues && !fits(0, to);
    }
    if !useful {
        copies.pop();
    }
    if distance < 0 {
        copies.reverse();
    }
    copies
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::TerminalRenderCell;

    fn rows(text: &str) -> Vec<TerminalRenderRow> {
        let row = |(at, content): (usize, char)| {
            let cell = TerminalRenderCell { graphemes: vec![content.into()], ..Default::default() };
            TerminalRenderRow { row: at as u16, col_count: 1, cells: vec![cell].into(), ..Default::default() }
        };
        text.chars().enumerate().map(row).collect()
    }

    fn whole(text: &str) -> TerminalRenderUpdate {
        let rows = rows(text);
        let op = TerminalRenderUpdateOp { kind: Kind::FullVisibleReplace, rows, ..Default::default() };
        TerminalRenderUpdate { cols: 1, rows: op.rows.len() as u16, ops: vec![op], ..Default::default() }
    }

    fn text(cache: &PacketRenderCache) -> String {
        cache.rows.iter().filter_map(|row| char::from_u32(row.cells[0].graphemes[0])).collect()
    }

    /// The reader ends with the rows that were wanted, and is sent as few as
    /// `sent` says.
    #[test]
    fn a_reader_gets_moved_rows_as_moves() {
        let steps = [
            ("abcdef", 6),
            ("bcdefg", 1),
            ("efgabc", 3),
            ("efgabc", 0),
            // A status line stays, and the rest goes down.
            ("xefgac", 1),
            ("yxefgc", 1),
            ("......", 6),
            ("..ab..", 2),
            (".ab...", 0),
            ("ab.ab.", 2),
        ];
        let (mut shown, mut reader) = (Shown::default(), PacketRenderCache::default());
        for (generation, (wanted, sent)) in (1..).zip(steps) {
            let mut update = whole(wanted);
            shown.bring_to(&mut update);
            let replaced: usize = update.ops.iter().filter(|op| op.kind != Kind::ScrollCopy).map(|op| op.rows.len()).sum();
            assert_eq!(replaced, sent, "{wanted}: {:?}", update.ops);
            update.render_generation = generation;
            reader.store(RenderBundle::live(update, Vec::new()));
            assert_eq!(text(&reader), wanted);
        }
    }

    #[test]
    fn a_newer_frame_with_the_same_rows_is_a_change() {
        let mut cache = PacketRenderCache::default();
        for (generation, ops) in [(1, whole("abc").ops), (2, Vec::new())] {
            let update = TerminalRenderUpdate { render_generation: generation, ops, ..whole("abc") };
            cache.store(RenderBundle::live(update, Vec::new()));
        }
        let since = |generation| cache.since(generation).unwrap().packet.update;
        assert!(since(1).ops.is_empty());
        assert_eq!((since(1).dirty, since(2).dirty), (DirtyState::Partial, DirtyState::Clean));
    }

    #[test]
    fn a_new_grid_starts_from_every_row() {
        let mut shown = Shown::default();
        for (text, alternate) in [("abc", false), ("abc", true), ("abcd", true), ("abcd", false)] {
            let mut update = whole(text);
            update.terminal_modes.active_alternate_screen = alternate;
            shown.bring_to(&mut update);
            assert_eq!(update.ops.len(), 1);
            assert_eq!(update.ops[0].kind, Kind::FullVisibleReplace);
            assert_eq!(update.ops[0].rows.len(), text.len());
        }
    }
}
