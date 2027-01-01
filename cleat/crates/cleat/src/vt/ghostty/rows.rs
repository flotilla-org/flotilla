//! The scrollback by position, for clients that keep its rows.

use std::hash::{DefaultHasher, Hash, Hasher};

use cleat_protocol::history::{HistoryExtent, HistoryRequest, HistoryRows, MAX_HISTORY_ROWS};

use super::{GhosttyTerminalScreen, GhosttyVtEngine, HistoryReader, RenderLinkCapture, ResolvedCell, MAX_RENDER_HYPERLINK_BYTES};
use crate::vt::ghostty_ffi::HistoryAnchor;

const PRIMARY: GhosttyTerminalScreen = GhosttyTerminalScreen::Primary;

/// The most cells in one answer, which keeps it well within a message.
const MAX_CELLS: usize = 32_768;

/// What a row's content rests on beside what scrolled into it. Another value
/// makes another history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Basis {
    screen: (u64, u64, u64),
    cols: u16,
    alternate: bool,
    /// Rows carry the colours that their palette gave them.
    colors: u64,
}

pub(super) struct Positions {
    extent: HistoryExtent,
    basis: Basis,
    /// The newest history row as of the last look, and its position. What was
    /// discarded above it since shows in how far it has moved up.
    newest: Option<(HistoryAnchor, u64)>,
}

impl Positions {
    pub(super) fn id(&self) -> u64 {
        self.extent.id
    }
}

fn new_id() -> u64 {
    (uuid::Uuid::new_v4().as_u128() as u64 >> 11).max(1)
}

impl GhosttyVtEngine {
    /// Where the history is now. Every resize has to be seen, since rows that
    /// went to the screen and came back may have changed there.
    pub(super) fn see_history(&mut self) -> Result<HistoryExtent, String> {
        let state = self.terminal.history_state(PRIMARY)?.ok_or("primary screen absent")?;
        let colors = self.render_state.get_colors()?;
        let mut hasher = DefaultHasher::new();
        for color in [&colors.foreground, &colors.background].into_iter().chain(&colors.palette) {
            (color.r, color.g, color.b).hash(&mut hasher);
        }
        let basis = Basis {
            screen: (state.screen_incarnation, state.reset_serial, state.history_clear_serial),
            cols: state.cols,
            alternate: self.terminal.active_screen()? == GhosttyTerminalScreen::Alternate,
            colors: hasher.finish(),
        };
        let rows = state.total_rows.saturating_sub(state.rows.into());

        let mut known = self.positions.take().filter(|known| known.basis == basis);
        let mut first = known.as_ref().map(|known| known.extent.first);
        if let Some((anchor, at)) = known.as_ref().and_then(|known| known.newest.as_ref()) {
            first = self.terminal.history_viewport(anchor)?.and_then(|now| at.checked_sub(now.offset));
        }
        let first =
            first.filter(|first| known.as_ref().is_some_and(|known| *first >= known.extent.first && first + rows >= known.extent.end));
        let extent = match (&known, first) {
            (Some(known), Some(first)) => HistoryExtent { id: known.extent.id, first, end: first + rows },
            _ => HistoryExtent { id: new_id(), first: 0, end: rows },
        };
        let newest = match rows.checked_sub(1) {
            None => None,
            Some(last) => {
                let last = u32::try_from(last).map_err(|err| err.to_string())?;
                let anchor = match known.take().and_then(|known| known.newest) {
                    Some((mut anchor, _)) => {
                        self.terminal.move_history_anchor(&mut anchor, PRIMARY, last)?;
                        anchor
                    }
                    None => self.terminal.history_anchor(PRIMARY, last)?,
                };
                Some((anchor, extent.end - 1))
            }
        };
        self.positions = Some(Positions { extent, basis, newest });
        Ok(extent)
    }

    pub(super) fn read_history_rows(&mut self, request: HistoryRequest) -> Result<HistoryRows, String> {
        let extent = self.see_history()?;
        let first = request.first.clamp(extent.first, extent.end);
        let none = HistoryRows { extent, first, ..Default::default() };
        if request.id != extent.id {
            return Ok(none);
        }
        let state = self.terminal.history_state(PRIMARY)?.ok_or("primary screen absent")?;
        let most = (MAX_CELLS / usize::from(state.cols.max(1))).max(1) as u64;
        let count = request.count.min(MAX_HISTORY_ROWS).into();
        let end = request.first.saturating_add(count).min(extent.end).min(first + most);
        let mut answer = HistoryRows { cols: state.cols, ..none };
        let mut links = RenderLinkCapture { screen: PRIMARY, offset: 0, remaining_bytes: MAX_RENDER_HYPERLINK_BYTES };
        let mut cells = vec![ResolvedCell::default(); state.cols.into()];
        let mut at = first;
        while at < end {
            links.offset = at - extent.first;
            let anchor = self.terminal.history_anchor(PRIMARY, u32::try_from(links.offset).map_err(|err| err.to_string())?)?;
            let reader = match &mut self.history_reader {
                Some(reader) => reader,
                none => none.insert(HistoryReader::new()?),
            };
            reader.state.capture(&self.terminal, &anchor)?;
            let colors = reader.state.get_colors()?;
            reader.state.populate_row_iterator(&mut self.row_iter)?;
            let (_, placements, _) = self.terminal.kitty_image_state_for_anchor(Some(&anchor))?;
            let window = at;
            while at < end && self.row_iter.next() {
                let raw = self.row_iter.get_raw_row()?;
                let in_window = (at - window) as u16;
                let mut row = self.read_render_row(in_window, raw, &colors, false, &mut cells, &mut links)?;
                row.row = answer.rows.len() as u16;
                let pictured = row.has_kitty_virtual_placeholder
                    || placements.iter().filter(|image| !image.is_virtual).any(|image| {
                        let top = i64::from(image.viewport_row);
                        (top..top + i64::from(image.grid_rows.max(1))).contains(&i64::from(in_window))
                    });
                if pictured {
                    answer.pictured.push(row.row);
                }
                answer.rows.push(row);
                at += 1;
            }
            if at == window {
                return Err("the history has no row where one should be".into());
            }
        }
        Ok(answer)
    }

    /// Show a view from a position in the history, as its frames' rows stand.
    /// A position in another history changes nothing: the client hears of the
    /// present one with the next frame.
    pub(super) fn set_attachment_view_at(&mut self, id: u128, history: u64, row: u64) -> Result<Option<bool>, String> {
        let extent = self.see_history()?;
        if history != extent.id {
            return Ok(None);
        }
        let offset = row.max(extent.first) - extent.first;
        self.place_attachment_view(id, offset).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use cleat_protocol::provider::TerminalRenderRow;

    use super::*;
    use crate::vt::VtEngine;

    fn fed(cols: u16, rows: u16, bytes: impl AsRef<[u8]>) -> GhosttyVtEngine {
        let mut engine = GhosttyVtEngine::new(cols, rows);
        engine.feed(bytes.as_ref()).unwrap();
        engine
    }

    fn numbered(rows: std::ops::Range<u64>) -> String {
        rows.map(|row| format!("row {row}\r\n")).collect()
    }

    fn text(row: &TerminalRenderRow) -> String {
        row.cells.iter().flat_map(|cell| &cell.graphemes).filter_map(|scalar| char::from_u32(*scalar)).collect()
    }

    fn read(engine: &mut GhosttyVtEngine, extent: HistoryExtent, first: u64, count: u32) -> HistoryRows {
        engine.read_history_rows(HistoryRequest { id: extent.id, first, count }).unwrap()
    }

    #[test]
    fn a_row_keeps_its_position_as_older_ones_are_discarded() {
        let mut engine = fed(20, 5, numbered(0..10));
        let began = engine.see_history().unwrap();
        // Ten lines and the cursor's, less the screen.
        assert_eq!((began.first, began.end), (0, 6));
        for block in 0..400 {
            engine.feed(numbered(10 + block * 50..60 + block * 50).as_bytes()).unwrap();
            let now = engine.see_history().unwrap();
            assert_eq!((now.id, now.end), (began.id, 56 + block * 50));
        }
        let extent = engine.see_history().unwrap();
        assert!(extent.first > 0, "nothing was discarded");
        for first in [extent.first, extent.first + 100, extent.end - 3] {
            let answer = read(&mut engine, extent, first, 40);
            assert_eq!((answer.extent, answer.first), (extent, first));
            assert_eq!(answer.rows.len() as u64, 40.min(extent.end - first));
            for (place, row) in answer.rows.iter().enumerate() {
                assert_eq!((usize::from(row.row), text(row)), (place, format!("row {}", first + place as u64)));
            }
        }
        // What is asked for too late is left out.
        let late = read(&mut engine, extent, extent.first - 10, 15);
        assert_eq!((late.first, late.rows.len()), (extent.first, 5));
        assert!(read(&mut engine, extent, 0, 5).rows.is_empty());
        assert!(read(&mut engine, extent, extent.end, 5).rows.is_empty());
    }

    #[test]
    fn a_history_of_which_nothing_is_left_is_another() {
        let mut engine = fed(20, 5, numbered(0..10));
        let was = engine.see_history().unwrap();
        engine.feed(numbered(10..40_000).as_bytes()).unwrap();
        let now = engine.see_history().unwrap();
        assert_ne!(now.id, was.id);
        let answer = read(&mut engine, was, 0, 5);
        assert_eq!((answer.extent, answer.rows.len()), (now, 0));
    }

    #[test]
    fn a_clear_that_leaves_the_screen_alone_is_a_change_of_it() {
        let mut engine = fed(20, 5, numbered(0..10));
        let was = engine.see_history().unwrap();
        assert!(engine.screen_change().unwrap().unwrap().damaged);
        assert!(!engine.screen_change().unwrap().unwrap().damaged);
        engine.feed(b"\x1b[3J").unwrap();
        assert!(engine.screen_change().unwrap().unwrap().damaged);
        let now = engine.see_history().unwrap();
        assert_ne!(now.id, was.id);
        assert_eq!((now.first, now.end), (0, 0));
    }

    #[test]
    fn rows_come_as_a_frame_has_them() {
        let styled = "\x1b[1;38;5;9;48;2;1;2;3mab\x1b[0m \x1b]8;;http://host/\x1b\\link\x1b]8;;\x1b\\ 漢\r\n";
        let mut engine = fed(20, 5, styled);
        let live = engine.render_update(cleat_protocol::provider::DirtyState::Full).unwrap().ops[0].rows[0].clone();
        engine.feed(numbered(0..10).as_bytes()).unwrap();
        let extent = engine.see_history().unwrap();
        let kept = read(&mut engine, extent, 0, 1).rows.remove(0);
        assert_eq!(kept.cells, live.cells);
        assert_eq!(kept.cells[3].style.hyperlink_uri, b"http://host/");
    }

    #[test]
    fn rows_under_an_image_say_so() {
        let mut engine = GhosttyVtEngine::new(20, 5);
        engine.set_cell_size(10, 20).unwrap();
        engine.feed(b"one\r\n\x1b_Ga=T,f=32,s=1,v=1,c=4,r=2,C=1;ESIz/w==\x1b\\two\r\nthree\r\nfour\r\n").unwrap();
        engine.feed(numbered(0..10).as_bytes()).unwrap();
        let extent = engine.see_history().unwrap();
        // Each window over the history sees it, wherever it starts.
        for first in 0..5 {
            let answer = read(&mut engine, extent, first, 8);
            let pictured: Vec<u64> = answer.pictured.iter().map(|row| answer.first + u64::from(*row)).collect();
            assert_eq!(pictured, [1, 2].into_iter().filter(|row| *row >= first).collect::<Vec<_>>(), "from {first}");
        }
    }
}
