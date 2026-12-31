//! The inline table's column widths: each column opens as wide as its header
//! and the values in view, up to [`LIMIT`], and the room left over goes to
//! the columns that limit cuts.

use std::collections::HashMap;

use binnacle_core::{Axis, Grid, Key};

use crate::width::width;
use crate::{Content, fit_width};

/// The widest a column opens while others want the room too, in cells.
const LIMIT: f32 = 40.0;

/// What each column opened with. A column is measured once, over the first
/// rows it shows with, so a row that comes or changes later moves nothing;
/// only the share of the room left over follows the terminal's width and the
/// columns shown. A size the Layout or the user set is never touched.
#[derive(Default)]
pub(super) struct Fitted {
    /// The width that fits each column whole.
    whole: HashMap<Key, f32>,
    /// The sizes this set. One that no longer matches is the user's.
    set: HashMap<Key, f32>,
    /// What the room was last shared for: its cells, and the columns shown.
    shared: Option<(f32, Vec<Key>)>,
}

impl Fitted {
    /// Sizes the columns `shown` for the Grid's current Snapshot and returns
    /// whether any size changed, so the frame wants laying out again.
    pub(super) fn settle(
        &mut self,
        grid: &mut Grid,
        content: &impl Content,
        shown: &[Key],
    ) -> bool {
        let snapshot = grid.snapshot();
        let rows: Vec<Key> = (snapshot.drawn(Axis::Rows))
            .filter_map(|item| item.key)
            .collect();
        let gaps = snapshot.gap(Axis::Cols) * shown.len().saturating_sub(1) as f32;
        let room = snapshot.extent(Axis::Cols) - snapshot.header(Axis::Cols) - gaps;
        let now = Some((room, shown.to_vec()));
        // An empty table has nothing to fit yet: its first rows settle it.
        if rows.is_empty() || (self.shared == now) {
            return false;
        }
        self.shared = now;
        let mut open: Vec<(Key, f32)> = Vec::new();
        let mut taken = 0.0;
        for &col in shown {
            let size = grid.size_override(Axis::Cols, col);
            match size.filter(|size| self.set.get(&col) != Some(size)) {
                Some(theirs) => taken += theirs,
                None => {
                    let whole = *(self.whole.entry(col)).or_insert_with(|| {
                        // A header keeps cells for the marker a sort puts there:
                        // its arrow, and its rank among several keys.
                        let header = width(&content.column_header(col)) + 2;
                        fit_width(content, &rows, col).max(header) as f32
                    });
                    open.push((col, whole));
                }
            }
        }
        let mut changed = false;
        for (col, size) in share(&open, room - taken, LIMIT.min(room.max(1.0))) {
            if grid.size_override(Axis::Cols, col) != Some(size) {
                grid.set_size(Axis::Cols, col, size);
                changed = true;
            }
            if let Some(size) = grid.size_override(Axis::Cols, col) {
                self.set.insert(col, size);
            }
        }
        changed
    }
}

/// Each column at the width that fits it, up to `limit`, and `room`'s
/// cells left over shared evenly among those the limit cuts.
fn share(whole: &[(Key, f32)], room: f32, limit: f32) -> Vec<(Key, f32)> {
    let mut sizes: Vec<(Key, f32)> = (whole.iter())
        .map(|&(col, whole)| (col, whole.min(limit)))
        .collect();
    let mut left = (room - sizes.iter().map(|(_, size)| size).sum::<f32>()).floor();
    loop {
        let cut: Vec<usize> = (0..sizes.len())
            .filter(|&i| sizes[i].1 < whole[i].1)
            .collect();
        if cut.is_empty() || left < 1.0 {
            return sizes;
        }
        let each = (left / cut.len() as f32).floor().max(1.0);
        for i in cut {
            let more = each.min(whole[i].1 - sizes[i].1).min(left);
            sizes[i].1 += more;
            left -= more;
        }
    }
}
