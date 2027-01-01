//! Rows of a session's scrollback by position, for a client to keep.

use serde::{Deserialize, Serialize};

use crate::provider::TerminalRenderRow;

/// The most rows one answer holds.
pub const MAX_HISTORY_ROWS: u32 = 256;

/// The scrollback above the screen. A row's position counts from the first row
/// the history ever had, so it stays the same as rows are added below and
/// discarded above.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HistoryExtent {
    /// Another number means another history: no row kept of the last one
    /// stands. Below 2^53, so that a browser can hold it.
    pub id: u64,
    /// The oldest row still there.
    pub first: u64,
    /// One past the newest, which is where the screen's first row stands.
    pub end: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryRequest {
    pub id: u64,
    pub first: u64,
    pub count: u32,
}

/// The rows from `first` on that the request named and the history has. None
/// at all when the request was for another history than `extent` says there is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryRows {
    pub extent: HistoryExtent,
    pub first: u64,
    pub cols: u16,
    /// Each row's own number is its place in this list.
    pub rows: Vec<TerminalRenderRow>,
    /// Places in this list where an image lies over the row. Only a frame from
    /// the daemon shows it.
    pub pictured: Vec<u16>,
}
