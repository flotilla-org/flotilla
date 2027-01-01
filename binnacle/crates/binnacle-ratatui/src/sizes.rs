//! Initial sizes per item, as the web widget's `initialColumnWidth` and
//! `initialRowHeight` give them: chosen by the host per Key, set as Size
//! Overrides once per Key, and never over a size the user set.

use std::collections::{HashMap, HashSet};

use binnacle_core::{Axis, Grid, Key, StripItem};

use crate::width::width;
use crate::{Content, fit_width};

/// An item's starting size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InitialSize {
    /// The axis's default size.
    Default,
    /// This many cells.
    Cells(f32),
    /// A column's header and the values in view, as a double-click on its
    /// edge fits it. Rows hold one line, so a row's fit is the default.
    Fit,
    /// As [`InitialSize::Fit`], up to this many cells, with room in the header
    /// for the marks of a sort. The room the columns leave goes to those this
    /// cuts, and is shared again when it or the columns shown change; what a
    /// column's values want is measured once. A table with no row waits for
    /// its first. For a row, the default.
    FitUpTo(f32),
    /// A share of the room the axis has left, equal among the items that
    /// fill, once every item is laid out. An item that already is as large
    /// as its share keeps its size, and an axis that overflows fills nothing.
    Fill,
}

type Choose = Box<dyn FnMut(Key) -> InitialSize>;

#[derive(Default)]
struct Pending {
    seen: HashSet<Key>,
    fits: Vec<Key>,
    fills: Vec<Key>,
}

/// Seeds each item's size when its Key first appears. Hand it a function
/// from Key to [`InitialSize`] per axis, then call [`InitialSizes::settle`]
/// each frame after the Grid's windows are filled ([`crate::begin_frame`]),
/// laying the frame out again while it returns `true`: fits wait for the
/// values in view, and fills for the fits.
///
/// Each Key is asked once. A Size Override already on the item, set by the
/// user (or restored from a layout) before it was seeded, or after, wins:
/// a later resize is never undone, and an item scrolled out and back keeps
/// its size.
#[derive(Default)]
pub struct InitialSizes {
    choose: [Option<Choose>; 2],
    pending: [Pending; 2],
    /// The fits and fills set, by Key.
    computed: [HashMap<Key, f32>; 2],
    /// The columns that fit up to a limit: the width that shows each whole
    /// once measured, and its limit.
    capped: HashMap<Key, (Option<f32>, f32)>,
    /// What the room was last shared for: its cells, and the columns shown.
    shared: Option<(f32, Vec<Key>)>,
}

impl InitialSizes {
    pub fn new() -> Self {
        Self::default()
    }

    /// Each column's starting width, by its Key.
    pub fn columns(mut self, choose: impl FnMut(Key) -> InitialSize + 'static) -> Self {
        self.choose[Axis::Cols.index()] = Some(Box::new(choose));
        self
    }

    /// Each row's starting height, by its Key.
    pub fn rows(mut self, choose: impl FnMut(Key) -> InitialSize + 'static) -> Self {
        self.choose[Axis::Rows.index()] = Some(Box::new(choose));
        self
    }

    /// Whether `size` is the fit or fill this set for `key` on `axis`:
    /// the widget's own, not the host's or the user's. A size the user sets
    /// equal to it cannot be told apart, and counts as computed too.
    pub fn computed(&self, axis: Axis, key: Key, size: f32) -> bool {
        self.computed[axis.index()].get(&key) == Some(&size)
    }

    /// Seeds the sizes the Grid's current Snapshot makes possible, and
    /// returns whether any size changed, so the frame wants laying out again.
    /// `content` measures fits through its Cell Renderers.
    pub fn settle(&mut self, grid: &mut Grid, content: &impl Content) -> bool {
        let drawn = keys(grid.snapshot().strip(Axis::Cols));
        self.settle_columns(grid, content, &drawn)
    }

    /// As [`InitialSizes::settle`], for a host that knows every column shown,
    /// `columns`: those pinned or scrolled out of view are sized with the rest.
    pub fn settle_columns(
        &mut self,
        grid: &mut Grid,
        content: &impl Content,
        columns: &[Key],
    ) -> bool {
        let rows = keys(grid.snapshot().strip(Axis::Rows));
        let mut changed = self.arrive(grid, Axis::Rows, rows);
        changed |= self.arrive(grid, Axis::Cols, columns.to_vec());
        changed |= self.share(grid, content, columns);
        let shown: Vec<Option<Key>> = grid
            .snapshot()
            .drawn(Axis::Rows)
            .map(|item| item.key)
            .collect();
        let rows: Option<Vec<Key>> = shown.into_iter().collect();
        for axis in Axis::ALL {
            let pending = &mut self.pending[axis.index()];
            let mut fitted = false;
            if axis == Axis::Cols {
                for key in std::mem::take(&mut pending.fits) {
                    if grid.size_override(axis, key).is_some() {
                        continue;
                    }
                    let Some(rows) = &rows else {
                        pending.fits.push(key);
                        continue;
                    };
                    let width = fit_width(content, rows, key).max(1);
                    compute(grid, &mut self.computed, axis, key, width as f32);
                    fitted = true;
                }
            }
            if !pending.fits.is_empty() || fitted || pending.fills.is_empty() {
                changed |= fitted;
                continue;
            }
            changed |= fill(grid, axis, &mut pending.fills, &mut self.computed);
        }
        changed
    }

    /// Asks for the Keys of `axis` that have not been asked: fixed sizes are
    /// set now, fits and fills wait.
    fn arrive(&mut self, grid: &mut Grid, axis: Axis, keys: Vec<Key>) -> bool {
        let a = axis.index();
        let Some(choose) = self.choose[a].as_mut() else {
            return false;
        };
        let pending = &mut self.pending[a];
        let mut changed = false;
        for key in keys {
            if !pending.seen.insert(key) {
                continue;
            }
            match choose(key) {
                InitialSize::Default => {}
                InitialSize::Cells(size) => {
                    if grid.size_override(axis, key).is_none() {
                        grid.set_size(axis, key, size);
                        changed = true;
                    }
                }
                InitialSize::Fit if axis == Axis::Cols => pending.fits.push(key),
                InitialSize::FitUpTo(limit) if axis == Axis::Cols => {
                    self.capped.insert(key, (None, limit));
                }
                InitialSize::Fit | InitialSize::FitUpTo(_) => {}
                InitialSize::Fill => pending.fills.push(key),
            }
        }
        changed
    }

    /// Sizes the columns that fit up to a limit among `columns`, those shown.
    fn share(&mut self, grid: &mut Grid, content: &impl Content, columns: &[Key]) -> bool {
        let snapshot = grid.snapshot();
        let rows: Vec<Key> = (snapshot.drawn(Axis::Rows))
            .filter_map(|item| item.key)
            .collect();
        let gaps = snapshot.gap(Axis::Cols) * columns.len().saturating_sub(1) as f32;
        let room = snapshot.extent(Axis::Cols) - snapshot.header(Axis::Cols) - gaps;
        let now = Some((room, columns.to_vec()));
        if self.capped.is_empty() || rows.is_empty() || self.shared == now {
            return false;
        }
        self.shared = now;
        let every = columns.len() as u64 == snapshot.count(Axis::Cols);
        let mut left = room;
        let mut open: Vec<Open> = Vec::new();
        for &col in columns {
            let set = grid.size_override(Axis::Cols, col);
            let theirs = set.filter(|&size| !self.computed(Axis::Cols, col, size));
            match self.capped.get_mut(&col).filter(|_| theirs.is_none()) {
                Some((whole, limit)) => {
                    let whole = *whole.get_or_insert_with(|| {
                        // The marks: a sort's arrow, and its rank among several keys.
                        let header = width(&content.column_header(col)) + 2;
                        fit_width(content, &rows, col).max(header) as f32
                    });
                    let size = whole.min(limit.min(room.max(1.0)));
                    left -= size;
                    open.push(Open { col, whole, size });
                }
                None => left -= set.unwrap_or(grid.default_size(Axis::Cols)),
            }
        }
        // With columns not known yet, the axis has no room to give.
        if every {
            widen(&mut open, left.floor());
        }
        let mut changed = false;
        for Open { col, size, .. } in open {
            if grid.size_override(Axis::Cols, col) != Some(size) {
                compute(grid, &mut self.computed, Axis::Cols, col, size);
                changed = true;
            }
        }
        changed
    }
}

/// A column that fits up to a limit, being sized.
struct Open {
    col: Key,
    /// The width that shows it whole.
    whole: f32,
    size: f32,
}

/// Shares `left` cells evenly among the columns that are cut.
fn widen(open: &mut [Open], mut left: f32) {
    loop {
        let cut = open.iter().filter(|col| col.size < col.whole).count();
        if cut == 0 || left < 1.0 {
            return;
        }
        let each = (left / cut as f32).floor().max(1.0);
        for col in open.iter_mut().filter(|col| col.size < col.whole) {
            let more = each.min(col.whole - col.size).min(left);
            col.size += more;
            left -= more;
        }
    }
}

fn keys(items: &[StripItem]) -> Vec<Key> {
    items.iter().filter_map(|item| item.key).collect()
}

/// Sets `size` on the item as a Size Override, recording it as computed.
fn compute(
    grid: &mut Grid,
    computed: &mut [HashMap<Key, f32>; 2],
    axis: Axis,
    key: Key,
    size: f32,
) {
    grid.set_size(axis, key, size);
    if let Some(set) = grid.size_override(axis, key) {
        computed[axis.index()].insert(key, set);
    }
}

/// Shares the room left on `axis` between `fills`, once every item is in the
/// Strip from the first; whether any size changed. Otherwise leaves `fills`
/// for a later frame.
fn fill(
    grid: &mut Grid,
    axis: Axis,
    fills: &mut Vec<Key>,
    computed: &mut [HashMap<Key, f32>; 2],
) -> bool {
    let sized: HashSet<Key> = grid.size_overrides(axis).map(|(key, _)| key).collect();
    let snapshot = grid.snapshot();
    let strip = snapshot.strip(axis);
    if snapshot.extent(axis) <= snapshot.header(axis) || strip.iter().any(|i| i.key.is_none()) {
        return false;
    }
    let sharing: Vec<(Key, f32)> = strip
        .iter()
        .filter_map(|i| Some((i.key?, i.size)))
        .filter(|(key, _)| fills.contains(key) && !sized.contains(key))
        .collect();
    // Items past the Strip mean the axis already overflows: the fills keep the default.
    let whole = strip
        .first()
        .zip(strip.last())
        .filter(|(first, _)| first.position == 0 && strip.len() as u64 == snapshot.count(axis));
    let room = whole.map_or(0.0, |(first, last)| {
        let taken: f32 = sharing.iter().map(|(_, size)| size).sum();
        snapshot.extent(axis) - snapshot.header(axis) - (last.end() - first.offset) + taken
    });
    fills.clear();
    if sharing.is_empty() {
        return false;
    }
    let share = (room / sharing.len() as f32).floor();
    let mut changed = false;
    for (key, size) in sharing {
        if share > size {
            compute(grid, computed, axis, key, share);
            changed = true;
        }
    }
    changed
}
