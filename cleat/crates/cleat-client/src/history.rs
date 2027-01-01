//! The scrollback that an attachment keeps, so that its views move through it
//! without asking the daemon at each step.

use std::collections::BTreeMap;

use cleat_protocol::{
    history::{HistoryExtent, HistoryRequest, HistoryRows, MAX_HISTORY_ROWS},
    image_delivery::RenderBundle,
    provider::{
        DirtyState, TerminalRenderRow, TerminalRenderUpdate, TerminalRenderUpdateOp, TerminalRenderUpdateOpKind, TerminalScrollbarState,
        TerminalViewLink, TerminalViewportKind, ViewportCommand,
    },
};

/// With more rows than this, those further than [`NEAR`] from every view go.
const MAX_KEPT: usize = 4_096;
const NEAR: u64 = 1_024;

/// Rows asked for ahead of a view, on either side.
const AHEAD: u64 = MAX_HISTORY_ROWS as u64 / 2;

/// The view's first row, and how it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Scrolled {
    pub(crate) top: u64,
    /// The daemon draws it: something lies there that only a frame shows.
    pub(crate) served: bool,
    /// The rows of the last frame taken are those at `top`.
    pub(crate) shown: bool,
}

impl Scrolled {
    fn at(top: u64) -> Self {
        Self { top, served: false, shown: false }
    }
}

/// What a view needs before it can show its place in the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    Nothing,
    Rows(HistoryRequest),
    /// A frame drawn by the daemon.
    Frame,
}

#[derive(Debug, Default)]
pub(crate) struct Kept {
    /// What the daemon's last frame said. Every kept row is of this history.
    extent: Option<HistoryExtent>,
    cols: u16,
    alternate: bool,
    /// Rows by position. `None` for one with an image over it.
    rows: BTreeMap<u64, Option<TerminalRenderRow>>,
    asked: Option<HistoryRequest>,
    /// The history has changed, and the frame that says so is on its way.
    behind: bool,
    /// The daemon gave no rows where it says that there are some.
    unreadable: bool,
}

impl Kept {
    pub(crate) fn extent(&self) -> Option<HistoryExtent> {
        self.extent
    }

    /// Take the extent a frame came with, and keep `places` where they were.
    /// One that has nothing left to show becomes `None`.
    pub(crate) fn framed<'a>(
        &mut self,
        extent: Option<HistoryExtent>,
        (cols, alternate): (u16, bool),
        places: impl Iterator<Item = &'a mut Option<Scrolled>>,
    ) {
        let (Some(now), Some(was)) = (extent, self.extent) else {
            for place in places {
                *place = None;
            }
            *self = Self { extent, cols, alternate, ..Self::default() };
            return;
        };
        if now.id == was.id {
            let extent = HistoryExtent { id: now.id, first: now.first.max(was.first), end: now.end.max(was.end) };
            self.extent = Some(extent);
            self.rows = self.rows.split_off(&extent.first);
            for place in places {
                if let Some(at) = place.as_mut().filter(|at| at.top < extent.first) {
                    (at.top, at.shown) = (extent.first, false);
                }
            }
            return;
        }
        // The same rows laid out again leave a view as far from the end as it
        // was. Another history of the same shape has none of what it showed.
        let laid_out_again = cols != self.cols || alternate != self.alternate || now.end - now.first == was.end - was.first;
        for place in places {
            *place = place.filter(|_| laid_out_again && now.end > now.first).map(|at| Scrolled {
                top: now.end.saturating_sub(was.end.saturating_sub(at.top).max(1)).max(now.first),
                ..Scrolled::at(0)
            });
        }
        *self = Self { extent: Some(now), cols, alternate, ..Self::default() };
    }

    /// Take the answer to the request made last. `tops` is where views are.
    pub(crate) fn answered(&mut self, answer: HistoryRows, tops: &[u64]) {
        let Some(asked) = self.asked.take() else { return };
        let Some(extent) = self.extent.as_mut() else { return };
        if answer.extent.id != extent.id || asked.id != extent.id {
            self.behind |= answer.extent.id != extent.id;
            return;
        }
        extent.first = extent.first.max(answer.extent.first);
        extent.end = extent.end.max(answer.extent.end);
        self.rows = self.rows.split_off(&extent.first);
        self.unreadable = answer.rows.is_empty()
            && asked.first < answer.extent.end
            && asked.first.saturating_add(asked.count.into()) > answer.extent.first;
        for (place, row) in answer.rows.into_iter().enumerate() {
            let pictured = answer.pictured.contains(&(place as u16));
            self.rows.insert(answer.first + place as u64, (!pictured).then_some(row));
        }
        if self.rows.len() > MAX_KEPT {
            self.rows.retain(|at, _| tops.iter().any(|top| at.abs_diff(*top) <= NEAR));
        }
    }

    /// Where `command` takes a view. `None` for the live screen.
    pub(crate) fn moved(&self, from: Option<Scrolled>, command: ViewportCommand) -> Option<Scrolled> {
        let extent = self.extent?;
        let top = match command {
            ViewportCommand::Bottom => return None,
            ViewportCommand::Top => extent.first,
            ViewportCommand::DeltaRows(rows) => from.map_or(extent.end, |at| at.top).saturating_add_signed(rows).max(extent.first),
        };
        if top >= extent.end {
            return None;
        }
        match from {
            Some(at) if at.top == top => Some(at),
            _ => Some(Scrolled::at(top)),
        }
    }

    /// What a view of `height` rows at `top` needs next. The screen goes
    /// under the history, where the live frame is known.
    pub(crate) fn needs(&self, top: u64, height: u16, live: Option<&RenderBundle>) -> Need {
        let Some(extent) = self.extent else { return Need::Nothing };
        let bottom = top.saturating_add(height.into());
        let pictured = self.rows.range(top..bottom).any(|(_, row)| row.is_none());
        let screen = live.filter(|_| bottom > extent.end).map(|live| &live.packet.update);
        let screen = screen.is_some_and(|live| live.terminal_modes.active_alternate_screen || !live.image_placements.is_empty());
        if pictured || screen || self.unreadable {
            return Need::Frame;
        }
        if self.behind || self.asked.is_some() {
            return Need::Nothing;
        }
        let missing = |from: u64, to: u64| (from..to.min(extent.end)).find(|at| !self.rows.contains_key(at));
        let run = |first: u64| {
            let most = first.saturating_add(MAX_HISTORY_ROWS.into()).min(extent.end);
            let end = self.rows.range(first..most).next().map_or(most, |(at, _)| *at);
            Need::Rows(HistoryRequest { id: extent.id, first, count: (end - first) as u32 })
        };
        // A run that is missing goes on upwards, which is the way people read.
        let above = (top.saturating_sub(AHEAD).max(extent.first)..top).rev().find(|at| !self.rows.contains_key(at));
        if let Some(first) = missing(top, bottom) {
            let reach = first.saturating_sub(MAX_HISTORY_ROWS as u64 - u64::from(height).min(MAX_HISTORY_ROWS as u64)).max(extent.first);
            let first = self.rows.range(reach..first).next_back().map_or(reach, |(at, _)| at + 1);
            return run(first);
        }
        if let Some(last) = above {
            let reach = (last + 1).saturating_sub(MAX_HISTORY_ROWS.into()).max(extent.first);
            return run(self.rows.range(reach..last).next_back().map_or(reach, |(at, _)| at + 1));
        }
        missing(bottom, bottom.saturating_add(AHEAD)).map_or(Need::Nothing, run)
    }

    pub(crate) fn asking(&mut self, request: HistoryRequest) {
        self.asked = Some(request);
    }

    pub(crate) fn scrollbar(&self, top: u64, height: u16) -> TerminalScrollbarState {
        let extent = self.extent.unwrap_or_default();
        let total = extent.end - extent.first + u64::from(height);
        TerminalScrollbarState::new(TerminalViewportKind::NormalScrollback, total, height, top.saturating_sub(extent.first))
    }

    /// Whether a view at `top` has all its rows.
    pub(crate) fn has(&self, top: u64, live: &RenderBundle) -> bool {
        let (Some(extent), Some(screen)) = (self.extent, live.packet.history) else { return false };
        let bottom = (top + u64::from(live.packet.update.rows)).min(screen.end);
        screen.id == extent.id && (top..bottom).all(|at| self.rows.get(&at).is_some_and(Option::is_some))
    }

    /// The frame at `top`, once it [`Self::has`] the rows. `live` is the whole
    /// live frame.
    pub(crate) fn frame(&self, top: u64, live: RenderBundle) -> (TerminalRenderUpdate, Vec<TerminalViewLink>) {
        let screen = live.packet.history.unwrap_or_default().end;
        let mut update = live.packet.update;
        let height = update.rows;
        let below: Vec<TerminalRenderRow> = std::mem::take(&mut update.ops).into_iter().flat_map(|op| op.rows).collect();
        let mut rows = Vec::with_capacity(height.into());
        let mut links = Vec::new();
        for place in 0..height {
            let at = top + u64::from(place);
            let row = match at.checked_sub(screen) {
                Some(row) => below.get(row as usize),
                None => self.rows.get(&at).and_then(Option::as_ref),
            };
            let mut row = row.cloned().unwrap_or_default();
            row.row = place;
            let linked = row.cells.iter().enumerate().filter(|(_, cell)| !cell.style.hyperlink_uri.is_empty());
            links.extend(linked.map(|(col, cell)| TerminalViewLink { col: col as u16, row: place, uri: cell.style.hyperlink_uri.clone() }));
            rows.push(row);
        }
        update.dirty = DirtyState::Full;
        update.ops = vec![TerminalRenderUpdateOp {
            kind: TerminalRenderUpdateOpKind::FullVisibleReplace,
            row_count: height,
            col_count: update.cols,
            rows,
            ..Default::default()
        }];
        update.cursor = Default::default();
        update.scrollbar = self.scrollbar(top, height);
        update.viewport_kind = update.scrollbar.viewport_kind;
        update.scrollback_offset_rows = update.scrollbar.viewport_top_row;
        update.image_resources.clear();
        update.image_placements.clear();
        update.virtual_placements.clear();
        (update, links)
    }
}
