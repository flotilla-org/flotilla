//! A Layout read from a Grid, and restored onto one, through the host's
//! [`IdMap`].

use binnacle_core as core;
use binnacle_core::{Axis, Edge, GRAND_TOTAL, Grid, Key};

use crate::view::{Level, Searched, ViewSpec};
use crate::{Bands, EdgePins, IdMap, Layout, Order, Pins, Sizes, Version};

impl<RowId: Clone, ColId: Clone> Layout<RowId, ColId> {
    /// The layout of `grid` as it stands: the View Spec last asked for
    /// (else the one applied), the pins, dormant or not, every Size
    /// Override and the band thicknesses, and no charts. An axis's order is the Grid's
    /// arrangement ([`Grid::arranged`]: the items a restored order and the
    /// moves since placed first), unset while there is none or a sort or
    /// grouping orders the axis. An item dropped past both the Window and
    /// the arrangement leaves it, so the order then ends before that item.
    /// Whatever names a Key `ids` does not know is left out;
    /// [`Layout::keeping`] puts back what a restored layout held for those.
    pub fn read(grid: &mut Grid, ids: &impl IdMap<RowId, ColId>) -> Self {
        let sizes = Axis::ALL.map(|axis| grid.size_overrides(axis).collect::<Vec<_>>());
        let arranged = Axis::ALL.map(|axis| grid.arranged(axis).to_vec());
        let s = grid.snapshot();
        let spec = s.requested_view().unwrap_or(s.applied_view());
        let row = |k: Key| ids.row_id(k);
        let col = |k: Key| ids.col_id(k);
        let [rows_arranged, cols_arranged] = arranged;
        let order = |axis: Axis, keys: Vec<Key>| (!sorted_or_grouped(spec, axis)).then_some(keys);
        let order = Order {
            rows: order(Axis::Rows, rows_arranged).map(|k| named(k, row)),
            cols: order(Axis::Cols, cols_arranged).map(|k| named(k, col)),
        };
        let order = Order {
            rows: order.rows.filter(|ids| !ids.is_empty()),
            cols: order.cols.filter(|ids| !ids.is_empty()),
        };
        let pins = |axis: Axis| Edge::ALL.map(|edge| s.pins(axis, edge).collect::<Vec<_>>());
        let [rows_pins, cols_pins] = Axis::ALL.map(pins);
        // Said only while the view places the one Grand Total after.
        let total = |axis: Axis| {
            let single = spec
                .grouping
                .as_ref()
                .is_some_and(|g| g.grand_total_after(axis) && !g.splits_values(axis));
            single.then(|| s.pins(axis, Edge::Trailing).any(|k| k == GRAND_TOTAL))
        };
        let [rows_sizes, cols_sizes] = sizes;
        Layout {
            version: Version,
            view: Some(ViewSpec::from_keys(spec, ids)),
            order: (!order.is_unset()).then_some(order),
            pins: Some(Pins {
                rows: edge_pins(&rows_pins, row, total(Axis::Rows)),
                cols: edge_pins(&cols_pins, col, total(Axis::Cols)),
            }),
            sizes: Some(Sizes {
                rows: sized(&rows_sizes, row),
                cols: sized(&cols_sizes, col),
            }),
            bands: Some(Bands {
                rows: f64::from(s.header(Axis::Rows)),
                cols: f64::from(s.header(Axis::Cols)),
            }),
            // A Grid has no charts: a host saving them sets them.
            charts: None,
        }
    }

    /// Puts this layout back on `grid`, each part it sets: the pins (the
    /// Grand Total's put as saved once the view is requested) and
    /// the band thicknesses at once, the Size Overrides at once (clearing
    /// those it does not list), the View Spec as an ordinary request, and
    /// each axis of the order as a move of the listed items to the front,
    /// through the Table Source's move path ([`Grid::arrange`]),
    /// unless they are in place already; either way they become the
    /// axis's arrangement. Whatever names an ID `ids` does not know is
    /// skipped, and this document keeps it.
    ///
    /// Returns the IDs of the order it could not place: those `ids` does
    /// not know, and every one on an axis the View Spec sorts or groups,
    /// which a move would undo. The Table Source may still refuse the move
    /// it asks for, as it answers the `MoveRequested`. Drain the Grid's
    /// Effects afterwards.
    pub fn restore(&self, grid: &mut Grid, ids: &impl IdMap<RowId, ColId>) -> Order<RowId, ColId> {
        let row = |id: &RowId| ids.row_key(id);
        let col = |id: &ColId| ids.col_key(id);
        if let Some(pins) = &self.pins {
            for edge in Edge::ALL {
                grid.set_pins(Axis::Rows, edge, &keys(pins.rows.edge(edge), row));
                grid.set_pins(Axis::Cols, edge, &keys(pins.cols.edge(edge), col));
            }
        }
        if let Some(sizes) = &self.sizes {
            set_sizes(grid, Axis::Rows, &sizes.rows, row);
            set_sizes(grid, Axis::Cols, &sizes.cols, col);
        }
        if let Some(bands) = &self.bands {
            grid.set_header(Axis::Rows, bands.rows as f32);
            grid.set_header(Axis::Cols, bands.cols as f32);
        }
        if let Some(view) = &self.view {
            grid.request_view(view.keys(ids));
        }
        // After the view request, whose default pin the saved one overrides.
        if let Some(pins) = &self.pins {
            // Not said: pinned by default, though the pins set above let go of it.
            grid.set_grand_total_pinned(Axis::Rows, pins.rows.grand_total.unwrap_or(true));
            grid.set_grand_total_pinned(Axis::Cols, pins.cols.grand_total.unwrap_or(true));
        }
        let mut unplaced = Order::default();
        let Some(order) = &self.order else {
            return unplaced;
        };
        let spec = match &self.view {
            Some(view) => view.keys(ids),
            None => {
                let s = grid.snapshot();
                s.requested_view().unwrap_or(s.applied_view()).clone()
            }
        };
        if let Some(rows) = &order.rows {
            unplaced.rows = some(place(grid, &spec, Axis::Rows, rows, row));
        }
        if let Some(cols) = &order.cols {
            unplaced.cols = some(place(grid, &spec, Axis::Cols, cols, col));
        }
        unplaced
    }
}

impl<RowId: Clone + PartialEq, ColId: Clone + PartialEq> Layout<RowId, ColId> {
    /// This layout, read from a Grid, with what `before` (the layout
    /// restored onto it) held for IDs `ids` does not know put back, since
    /// the Grid never held them. A list the user left as it was restored
    /// (a sort, the conditions, the hidden items, a quick filter's items,
    /// the levels, values, slicers and open groups, each edge's pins) comes
    /// back whole; one they changed stays as it is now. Sizes for unknown
    /// IDs come back, and so do unknown IDs in an order axis that still
    /// starts with the known ones `before` listed. An order axis unset now
    /// (sorted, say, or its move refused) comes back as `before` set it.
    /// Charts unset now come back as `before` had them: a host that means
    /// to save none sets `Some(vec![])`.
    pub fn keeping(mut self, before: &Self, ids: &impl IdMap<RowId, ColId>) -> Self {
        let row = |id: &RowId| ids.row_key(id).is_some();
        let col = |id: &ColId| ids.col_key(id).is_some();
        if let (Some(now), Some(was)) = (&mut self.view, &before.view) {
            keep_axis(&mut now.rows, &was.rows, col, row);
            keep_axis(&mut now.cols, &was.cols, row, col);
            if let (Some(now), Some(was)) = (&mut now.grouping, &was.grouping) {
                let level = |l: &Level<ColId>| match l {
                    Level::Field { field, .. } => col(field),
                    Level::Values { .. } => true,
                };
                keep(&mut now.row_levels, &was.row_levels, level);
                keep(&mut now.col_levels, &was.col_levels, level);
                keep(&mut now.values, &was.values, |v| {
                    v.field.as_ref().is_none_or(col)
                });
                keep(&mut now.slicers, &was.slicers, |c| col(&c.id));
                keep(
                    &mut now.row_axis.expand.except,
                    &was.row_axis.expand.except,
                    row,
                );
                keep(
                    &mut now.col_axis.expand.except,
                    &was.col_axis.expand.except,
                    col,
                );
            }
        }
        if let Some(was) = &before.order {
            let now = self.order.get_or_insert_with(Order::default);
            keep_order(&mut now.rows, &was.rows, row);
            keep_order(&mut now.cols, &was.cols, col);
        }
        if let (Some(now), Some(was)) = (&mut self.pins, &before.pins) {
            keep_pins(&mut now.rows, &was.rows, row);
            keep_pins(&mut now.cols, &was.cols, col);
        }
        if let (Some(now), Some(was)) = (&mut self.sizes, &before.sizes) {
            keep_sizes(&mut now.rows, &was.rows, row);
            keep_sizes(&mut now.cols, &was.cols, col);
        }
        // The Grid holds no charts, so a layout read from one keeps those
        // restored, unless the host has set its own.
        if self.charts.is_none() {
            self.charts = before.charts.clone();
        }
        self
    }
}

impl<Id> EdgePins<Id> {
    pub fn edge(&self, edge: Edge) -> &[Id] {
        match edge {
            Edge::Leading => &self.leading,
            Edge::Trailing => &self.trailing,
        }
    }

    fn edge_mut(&mut self, edge: Edge) -> &mut Vec<Id> {
        match edge {
            Edge::Leading => &mut self.leading,
            Edge::Trailing => &mut self.trailing,
        }
    }
}

/// Whether `spec` orders the items of `axis` itself, by a sort or a
/// grouping (a pivot's columns are its groups), so that a Layout's order
/// does not apply to them.
fn sorted_or_grouped(spec: &core::ViewSpec, axis: Axis) -> bool {
    let grouped = spec.grouping.as_ref().is_some_and(|g| match axis {
        Axis::Rows => !g.row_levels.is_empty() || g.pivot(),
        Axis::Cols => g.pivot(),
    });
    grouped || !spec.axis(axis).sort.is_empty()
}

/// Moves the items `list` names to the front of `axis`, returning those it
/// can't place.
fn place<Id: Clone>(
    grid: &mut Grid,
    spec: &core::ViewSpec,
    axis: Axis,
    list: &[Id],
    key: impl Fn(&Id) -> Option<Key>,
) -> Vec<Id> {
    if sorted_or_grouped(spec, axis) {
        return list.to_vec();
    }
    let unknown = list
        .iter()
        .filter(|id| key(id).is_none())
        .cloned()
        .collect();
    grid.arrange(axis, list.iter().filter_map(key).collect());
    unknown
}

fn set_sizes<Id>(
    grid: &mut Grid,
    axis: Axis,
    sizes: &[(Id, f64)],
    key: impl Fn(&Id) -> Option<Key>,
) {
    let listed: Vec<(Key, f32)> = (sizes.iter())
        .filter_map(|(id, size)| Some((key(id)?, *size as f32)))
        .collect();
    let stale: Vec<Key> = (grid.size_overrides(axis))
        .map(|(k, _)| k)
        .filter(|k| !listed.iter().any(|(l, _)| l == k))
        .collect();
    for k in stale {
        grid.clear_size(axis, k);
    }
    for (k, size) in listed {
        grid.set_size(axis, k, size);
    }
}

fn some<Id>(ids: Vec<Id>) -> Option<Vec<Id>> {
    (!ids.is_empty()).then_some(ids)
}

fn keys<Id>(ids: &[Id], key: impl Fn(&Id) -> Option<Key>) -> Vec<Key> {
    ids.iter().filter_map(key).collect()
}

fn named<Id>(keys: Vec<Key>, id: impl Fn(Key) -> Option<Id>) -> Vec<Id> {
    keys.into_iter().filter_map(id).collect()
}

fn edge_pins<Id>(
    pins: &[Vec<Key>; 2],
    id: impl Fn(Key) -> Option<Id> + Copy,
    grand_total: Option<bool>,
) -> EdgePins<Id> {
    let [leading, trailing] = pins.clone();
    EdgePins {
        leading: named(leading, id),
        trailing: named(trailing, id),
        grand_total,
    }
}

fn sized<Id>(sizes: &[(Key, f32)], id: impl Fn(Key) -> Option<Id>) -> Vec<(Id, f64)> {
    (sizes.iter())
        .filter_map(|&(k, size)| Some((id(k)?, f64::from(size))))
        .collect()
}

/// `now` becomes `before` if it is `before` less the items `known` does
/// not know.
fn keep<T: Clone + PartialEq>(now: &mut Vec<T>, before: &[T], known: impl Fn(&T) -> bool) {
    let mut known_before = before.iter().filter(|t| known(t));
    let same = now.len() == known_before.clone().count()
        && now.iter().all(|t| known_before.next() == Some(t));
    if same {
        *now = before.to_vec();
    }
}

fn keep_axis<CrossId: Clone + PartialEq, Id: Clone + PartialEq>(
    now: &mut crate::view::AxisView<CrossId, Id>,
    before: &crate::view::AxisView<CrossId, Id>,
    cross: impl Fn(&CrossId) -> bool + Copy,
    own: impl Fn(&Id) -> bool,
) {
    keep(&mut now.sort, &before.sort, |c| cross(&c.id));
    keep(&mut now.filter.conditions, &before.filter.conditions, |c| {
        cross(&c.id)
    });
    keep(&mut now.hidden, &before.hidden, own);
    if let (Some(now), Some(was)) = (&mut now.filter.quick, &before.filter.quick)
        && (&now.text, now.case_sensitive, now.regex) == (&was.text, was.case_sensitive, was.regex)
        && let (Searched::Items(now), Searched::Items(was)) = (&mut now.searches, &was.searches)
    {
        keep(now, was, cross);
    }
}

fn keep_pins<Id: Clone + PartialEq>(
    now: &mut EdgePins<Id>,
    before: &EdgePins<Id>,
    known: impl Fn(&Id) -> bool + Copy,
) {
    for edge in Edge::ALL {
        keep(now.edge_mut(edge), before.edge(edge), known);
    }
}

fn keep_sizes<Id: Clone + PartialEq>(
    now: &mut Vec<(Id, f64)>,
    before: &[(Id, f64)],
    known: impl Fn(&Id) -> bool,
) {
    for (id, size) in before {
        if !known(id) && !now.iter().any(|(n, _)| n == id) {
            now.push((id.clone(), *size));
        }
    }
}

/// `now`, an order axis read from the Grid, with `before`'s back: `before`
/// itself while `now` is unset (say a sort orders the axis now), else
/// `before` followed by the rest of `now` while `now` starts with
/// `before`'s known IDs, so its unknown ones come back.
fn keep_order<Id: Clone + PartialEq>(
    now: &mut Option<Vec<Id>>,
    before: &Option<Vec<Id>>,
    known: impl Fn(&Id) -> bool,
) {
    let Some(before) = before else {
        return;
    };
    let Some(now) = now.as_mut() else {
        *now = Some(before.clone());
        return;
    };
    let listed: Vec<&Id> = before.iter().filter(|id| known(id)).collect();
    if now.len() >= listed.len() && now.iter().zip(&listed).all(|(a, b)| a == *b) {
        let rest = now.split_off(listed.len());
        *now = before.clone();
        now.extend(rest);
    }
}
