//! The Grid as a wasm-bindgen class. Each input is one typed method: a new
//! Action or setting is a few lines here plus its call in `web/src`.

use binnacle_core::{
    Action, Aggregate, AggregateValue, AxisConfig, BucketKind, Depth, Form, Grid, Key, Outline,
    PointerEvent, TextQuery, Totals, Viewport,
};
use serde::Serialize;
use wasm_bindgen::prelude::*;

use std::collections::BTreeMap;

use crate::actions::{
    self, WireActionMark, WireAvailability, WireRowAction, WireRowConfirm, WireRowForm,
    WireRowMark, WireRowMenu,
};
use crate::codes::{self, axis, focus_step, position};
use crate::effect::{
    WireCondition, WireFindMatch, WireFindQuery, WireStamped, WireTextQuery, WireViewSpec,
};
use crate::grouping::{WireAggregate, WireAggregateValue, WireBucket, WireOutline};
use crate::snapshot::{Encoded, encode};
use crate::testing;

/// The serializer every value crossing to JS goes through: `u64` as `bigint`,
/// maps as plain objects, `None` as `null`.
pub(crate) fn to_js<T: Serialize + ?Sized>(value: &T) -> JsValue {
    let serializer = serde_wasm_bindgen::Serializer::new()
        .serialize_large_number_types_as_bigints(true)
        .serialize_maps_as_objects(true)
        .serialize_missing_as_null(true);
    value
        .serialize(&serializer)
        .unwrap_or_else(|e| wasm_bindgen::throw_str(&e.to_string()))
}

/// One axis's settings for [`WebGrid::new`], mirroring [`AxisConfig`].
#[wasm_bindgen]
#[derive(Clone, Copy, Debug)]
pub struct WebAxis(AxisConfig);

#[wasm_bindgen]
impl WebAxis {
    /// Rejects a count that is not a whole number up to 2^53 - 1.
    #[wasm_bindgen(constructor)]
    pub fn new(count: f64, default_size: f32) -> Result<WebAxis, JsError> {
        let count = codes::count(count).map_err(|e| JsError::new(&e.to_string()))?;
        Ok(WebAxis(AxisConfig::new(count, default_size)))
    }

    pub fn header(self, thickness: f32) -> WebAxis {
        WebAxis(self.0.header(thickness))
    }

    pub fn gap(self, gap: f32) -> WebAxis {
        WebAxis(self.0.gap(gap))
    }

    pub fn min_size(self, size: f32) -> WebAxis {
        WebAxis(self.0.min_size(size))
    }

    pub fn max_size(self, size: f32) -> WebAxis {
        WebAxis(self.0.max_size(size))
    }
}

#[wasm_bindgen]
pub struct WebGrid {
    pub(crate) grid: Grid,
    encoded: Encoded,
}

impl WebGrid {
    /// For a host in the same wasm module.
    pub fn grid_mut(&mut self) -> &mut Grid {
        &mut self.grid
    }
}

#[wasm_bindgen]
impl WebGrid {
    #[wasm_bindgen(constructor)]
    pub fn new(rows: WebAxis, cols: WebAxis) -> WebGrid {
        WebGrid {
            grid: Grid::new(rows.0, cols.0),
            encoded: Encoded::default(),
        }
    }

    /// Starts a frame. Returns `[rowStart, rowEnd, colStart, colEnd]`, `NaN`
    /// for an axis whose Window already covers what it needs.
    pub fn begin_frame(&mut self, width: f32, height: f32) -> Vec<f64> {
        let requests = self.grid.begin_frame(Viewport::new(width, height));
        let mut out = vec![f64::NAN; 4];
        for (a, range) in requests {
            out[a.index() * 2] = range.start as f64;
            out[a.index() * 2 + 1] = range.end as f64;
        }
        out
    }

    pub fn set_window(&mut self, a: u8, start: f64, keys: &[u64]) {
        let keys: Vec<Key> = keys.iter().map(|&k| Key(k)).collect();
        self.grid.set_window(axis(a), position(start), &keys);
    }

    /// The outlines of the items of axis `a` from Position `start`, after
    /// their Window: an array of outline objects (see [`crate::grouping`]).
    pub fn set_outlines(&mut self, a: u8, start: f64, outlines: JsValue) -> Result<(), JsError> {
        let outlines: Vec<WireOutline> = serde_wasm_bindgen::from_value(outlines)
            .map_err(|e| JsError::new(&format!("binnacle: bad outlines: {e}")))?;
        let outlines: Vec<Outline> = outlines.into_iter().map(Outline::from).collect();
        self.grid.set_outlines(axis(a), position(start), &outlines);
        Ok(())
    }

    /// Groups axis `a` by the base field `field` as its innermost level.
    pub fn group_by(&mut self, a: u8, field: u64) {
        self.grid.group_by(axis(a), Key(field));
    }

    /// Cycles axis `a`'s sort by `key`, an item of the other axis, as a
    /// Sort header click on its header does: how a level name in the
    /// corner sorts by its field.
    pub fn cycle_sort(&mut self, a: u8, key: u64, multi: bool) {
        self.grid.cycle_sort(axis(a), Key(key), multi);
    }

    /// Removes every level of axis `a`.
    pub fn ungroup(&mut self, a: u8) {
        self.grid.ungroup(axis(a));
    }

    /// Removes the level of axis `a` grouping by `field`; the values
    /// pseudo-level (`undefined`) is never removed this way.
    pub fn remove_level(&mut self, a: u8, field: Option<u64>) {
        self.grid.remove_level(axis(a), field.map(Key));
    }

    /// Moves the level of axis `a` grouping by `field` (`undefined`: the
    /// values pseudo-level) to the other axis.
    pub fn move_level(&mut self, a: u8, field: Option<u64>) {
        self.grid.move_level(axis(a), field.map(Key));
    }

    /// Adds `value`, a `{ field, aggregate, params? }` object, to the
    /// values, if the Table Source offers its aggregate.
    pub fn add_value(&mut self, value: JsValue) -> Result<(), JsError> {
        self.grid.add_value(aggregate_value(value)?);
        Ok(())
    }

    /// Removes `value` from the values, unless it is the only one.
    pub fn remove_value(&mut self, value: JsValue) -> Result<(), JsError> {
        self.grid.remove_value(&aggregate_value(value)?);
        Ok(())
    }

    /// Opens the group of axis `a` headed by the Group Item `key`. Returns
    /// `false` if its exceptions would pass the cap, so nothing was asked.
    pub fn expand(&mut self, a: u8, key: u64) -> bool {
        self.grid.expand(axis(a), Key(key)).is_ok()
    }

    /// Closes the group headed by `key`, as [`WebGrid::expand`] opens one.
    pub fn collapse(&mut self, a: u8, key: u64) -> bool {
        self.grid.collapse(axis(a), Key(key)).is_ok()
    }

    /// Opens the group headed by `key` if the latest request closes it, and
    /// closes it otherwise (a click on its disclosure mark).
    pub fn toggle(&mut self, a: u8, key: u64) -> bool {
        self.grid.toggle(axis(a), Key(key)).is_ok()
    }

    /// Opens the group headed by `key` and every group under it the Grid
    /// knows.
    pub fn expand_all(&mut self, a: u8, key: u64) -> bool {
        self.grid.expand_all(axis(a), Key(key)).is_ok()
    }

    /// Opens every group of axis `a` to `depth` levels (negative for all)
    /// and closes those below.
    pub fn expand_to(&mut self, a: u8, depth: f64) {
        let depth = match depth < 0.0 {
            true => Depth::All,
            false => Depth::Levels(depth as u32),
        };
        self.grid.expand_to(axis(a), depth);
    }

    /// Focus leaves the outline column for the body (Tab).
    pub fn leave_outline(&mut self) {
        self.grid.action(Action::LeaveOutline);
    }

    /// Text the user typed: in the outline column `*` opens everything
    /// under the focused group and a digit opens the rows to that many
    /// levels; elsewhere the Grid passes it on as `TextTyped`.
    pub fn type_text(&mut self, text: &str) {
        self.grid.action(Action::TypeText(text.into()));
    }

    /// Lays out the frame and returns its numbers; [`WebGrid::snapshot_keys`]
    /// returns its Keys.
    pub fn snapshot(&mut self) -> Vec<f64> {
        encode(&self.grid.snapshot(), &mut self.encoded);
        self.encoded.numbers.clone()
    }

    /// The Keys of the Snapshot last returned by [`WebGrid::snapshot`].
    pub fn snapshot_keys(&self) -> Vec<u64> {
        self.encoded.keys.clone()
    }

    /// Drains every queued Effect as an array of tagged objects.
    pub fn poll_effects(&mut self) -> JsValue {
        let effects: Vec<WireStamped> =
            std::iter::from_fn(|| self.grid.poll_effect().map(WireStamped::from)).collect();
        to_js(&effects)
    }

    pub fn set_header(&mut self, a: u8, thickness: f32) {
        self.grid.set_header(axis(a), thickness);
    }

    /// The sizes of the tiers of the Header Band heading axis `a`'s items
    /// in header form, outermost first; tiers past them share what is left.
    pub fn set_tiers(&mut self, a: u8, sizes: &[f32]) {
        self.grid.set_tiers(axis(a), sizes);
    }

    /// Draws axis `a`'s groups as an outline column (0) or as spanning
    /// headers (1): a view edit the host answers like any other.
    pub fn set_form(&mut self, a: u8, form: u8) {
        let form = match form {
            1 => Form::Header,
            _ => Form::Outline,
        };
        self.grid.set_form(axis(a), form);
    }

    /// The size of axis `a`'s items with no Size Override or content size,
    /// keeping the Scroll Anchor's item first. Clamped into the axis's size
    /// range; sizes that are not positive and finite are ignored.
    pub fn set_default_size(&mut self, a: u8, size: f32) {
        self.grid.set_default_size(axis(a), size);
    }

    pub fn set_gap(&mut self, a: u8, gap: f32) {
        self.grid.set_gap(axis(a), gap);
    }

    /// The least space between a pinned Strip and the scrolling Strip on
    /// axis `a` (the Gap where larger).
    pub fn set_edge_gap(&mut self, a: u8, gap: f32) {
        self.grid.set_edge_gap(axis(a), gap);
    }

    /// How far each end's pin zone on axis `a` reaches while headers are
    /// dragged.
    pub fn set_pin_zone(&mut self, a: u8, size: f32) {
        self.grid.set_pin_zone(axis(a), size);
    }

    /// The least length on axis `a` the pinned Strips leave to scroll:
    /// longer, they clip at their inside ends, the trailing one first.
    pub fn set_min_scrolling(&mut self, a: u8, length: f32) {
        self.grid.set_min_scrolling(axis(a), length);
    }

    /// The room kept past the last item on axis `a` when scrolled to the
    /// end, where a closing line is drawn.
    pub fn set_end_gap(&mut self, a: u8, gap: f32) {
        self.grid.set_end_gap(axis(a), gap);
    }

    pub fn set_size(&mut self, a: u8, key: u64, size: f32) {
        self.grid.set_size(axis(a), Key(key), size);
    }

    /// Pins the item with `key` to edge `edge` of axis `a` (see
    /// [`codes::edge`]), or moves it to the end of that edge's pins.
    pub fn pin(&mut self, a: u8, edge: u8, key: u64) {
        if let Some(edge) = codes::edge(edge) {
            self.grid.pin(axis(a), edge, Key(key));
        }
    }

    /// The Keys of axis `a` the Grid holds state on: Size Overrides, pins,
    /// hidden Keys, and the other axis's sort terms and conditions naming
    /// them (see [`binnacle_core::Grid::held_keys`]).
    pub fn held_keys(&self, a: u8) -> Vec<u64> {
        self.grid
            .held_keys(axis(a))
            .into_iter()
            .map(|k| k.0)
            .collect()
    }

    /// Drops every piece of state the Grid holds on `keys` of axis `a`,
    /// Keys whose paths no longer fit the levels (see
    /// [`binnacle_core::Grid::forget`]).
    pub fn forget(&mut self, a: u8, keys: &[u64]) {
        let keys: Vec<Key> = keys.iter().map(|&k| Key(k)).collect();
        self.grid.forget(axis(a), &keys);
    }

    /// Makes `keys` the pins of edge `edge` of axis `a`, in that order (see
    /// [`binnacle_core::Grid::set_pins`]).
    pub fn set_pins(&mut self, a: u8, edge: u8, keys: &[u64]) {
        if let Some(edge) = codes::edge(edge) {
            let keys: Vec<Key> = keys.iter().map(|&k| Key(k)).collect();
            self.grid.set_pins(axis(a), edge, &keys);
        }
    }

    /// Pins the Grand Total of axis `a`, or unpins it (see
    /// [`binnacle_core::Grid::set_grand_total_pinned`]).
    pub fn set_grand_total_pinned(&mut self, a: u8, pinned: bool) {
        self.grid.set_grand_total_pinned(axis(a), pinned);
    }

    /// The Keys pinned to edge `edge` of axis `a`, in pin order, dormant
    /// pins included, without laying out a frame; none for a bad edge.
    pub fn pin_keys(&self, a: u8, edge: u8) -> Vec<u64> {
        codes::edge(edge).map_or_else(Vec::new, |edge| {
            self.grid.pins(axis(a), edge).map(|k| k.0).collect()
        })
    }

    pub fn unpin(&mut self, a: u8, key: u64) {
        self.grid.unpin(axis(a), Key(key));
    }

    /// "Freeze up to here" on the item with `key` on axis `a`.
    pub fn freeze(&mut self, a: u8, key: u64) {
        self.grid.freeze(axis(a), Key(key));
    }

    /// The Size Override for the item with `key` on axis `a`; NaN for none.
    pub fn size_override(&self, a: u8, key: u64) -> f64 {
        self.grid
            .size_override(axis(a), Key(key))
            .map_or(f64::NAN, f64::from)
    }

    /// The Keys of every Size Override on axis `a`, in Key order;
    /// `size_override_sizes` gives their sizes in the same order.
    pub fn size_override_keys(&self, a: u8) -> Vec<u64> {
        self.grid
            .size_overrides(axis(a))
            .map(|(k, _)| k.0)
            .collect()
    }

    /// The sizes of every Size Override on axis `a`, in Key order.
    pub fn size_override_sizes(&self, a: u8) -> Vec<f32> {
        self.grid.size_overrides(axis(a)).map(|(_, s)| s).collect()
    }

    /// What the Table Source supports when viewing axis `a` by `key`, an
    /// item of the other axis; see [`codes::support`].
    pub fn set_support(&mut self, a: u8, key: u64, bits: u32) {
        self.grid
            .set_support(axis(a), Key(key), codes::support(bits));
    }

    /// A Change Notice on axis `a`; see [`codes::notice`].
    pub fn notify(&mut self, a: u8, code: u8, first: f64, second: f64) {
        self.grid
            .notify(axis(a), codes::notice(code, first, second));
    }

    /// The View Spec the Table Source now applies, shaped as `ViewRequested`
    /// carries it, with each axis's unfiltered count (NaN if unknown).
    pub fn view_applied(
        &mut self,
        spec: JsValue,
        total_rows: f64,
        total_cols: f64,
    ) -> Result<(), JsError> {
        let spec = view_spec(spec)?;
        let totals = Totals {
            rows: codes::total(total_rows),
            cols: codes::total(total_cols),
        };
        self.grid.view_applied(spec, totals);
        Ok(())
    }

    /// The Table Source's news, not an answer: the View Spec it applies now,
    /// or new totals, as for `view_applied`. Answers still due stay due.
    pub fn view_changed(
        &mut self,
        spec: JsValue,
        total_rows: f64,
        total_cols: f64,
    ) -> Result<(), JsError> {
        let spec = view_spec(spec)?;
        let totals = Totals {
            rows: codes::total(total_rows),
            cols: codes::total(total_cols),
        };
        self.grid.view_changed(spec, totals);
        Ok(())
    }

    /// Requests the whole of `spec`, shaped as `ViewRequested` carries it.
    pub fn request_view(&mut self, spec: JsValue) -> Result<(), JsError> {
        let spec = view_spec(spec)?;
        self.grid.request_view(spec);
        Ok(())
    }

    /// Requests the latest View Spec again, so the Table Source filters rows
    /// the user's edits left unmatched.
    pub fn reapply_view(&mut self) {
        self.grid.reapply_view();
    }

    /// Sets the quick filter of axis `a` to `query`, a Text Query shaped as
    /// `ViewRequested` carries it, or clears it with `null`.
    pub fn set_quick_filter(&mut self, a: u8, query: JsValue) -> Result<(), JsError> {
        let query: Option<WireTextQuery> =
            serde_wasm_bindgen::from_value(query).map_err(|e| JsError::new(&e.to_string()))?;
        self.grid
            .set_quick_filter(axis(a), query.map(TextQuery::from));
        Ok(())
    }

    /// Adds `condition`, shaped as `ViewRequested` carries it, to the
    /// conditions of axis `a`.
    pub fn add_condition(&mut self, a: u8, condition: JsValue) -> Result<(), JsError> {
        let condition = self::condition(condition)?;
        self.grid.add_condition(axis(a), condition);
        Ok(())
    }

    /// Removes the first condition of axis `a` equal to `condition`.
    pub fn remove_condition(&mut self, a: u8, condition: JsValue) -> Result<(), JsError> {
        let condition = self::condition(condition)?;
        self.grid.remove_condition(axis(a), &condition);
        Ok(())
    }

    /// Puts `to` in place of the first condition of axis `a` equal to `from`.
    pub fn replace_condition(&mut self, a: u8, from: JsValue, to: JsValue) -> Result<(), JsError> {
        let (from, to) = (self::condition(from)?, self::condition(to)?);
        self.grid.replace_condition(axis(a), &from, to);
        Ok(())
    }

    /// Adds `condition` to the slicers, which filter the base fields (shown
    /// or not) before anything is grouped or aggregated.
    pub fn add_slicer(&mut self, condition: JsValue) -> Result<(), JsError> {
        self.grid.add_slicer(self::condition(condition)?);
        Ok(())
    }

    /// Removes the first slicer equal to `condition`.
    pub fn remove_slicer(&mut self, condition: JsValue) -> Result<(), JsError> {
        self.grid.remove_slicer(&self::condition(condition)?);
        Ok(())
    }

    /// Puts `to` in place of the first slicer equal to `from`.
    pub fn replace_slicer(&mut self, from: JsValue, to: JsValue) -> Result<(), JsError> {
        let (from, to) = (self::condition(from)?, self::condition(to)?);
        self.grid.replace_slicer(&from, to);
        Ok(())
    }

    /// The aggregates the Table Source offers over `key` (an item of the
    /// other axis) when grouping axis `a`: `{ name, params? }` objects, the
    /// field-less count aside.
    pub fn set_aggregates(&mut self, a: u8, key: u64, aggregates: JsValue) -> Result<(), JsError> {
        let aggregates: Vec<WireAggregate> = serde_wasm_bindgen::from_value(aggregates)
            .map_err(|e| JsError::new(&format!("binnacle: not a list of aggregates: {e}")))?;
        let aggregates = (aggregates.into_iter())
            .map(|a| Aggregate::new(a.name).with_params(a.params))
            .collect();
        self.grid.set_aggregates(axis(a), Key(key), aggregates);
        Ok(())
    }

    /// The buckets the Table Source offers a level over `key` (an item of
    /// the other axis) when grouping axis `a`: `{ name, params? }` objects,
    /// `params` naming the parameters each takes.
    pub fn set_buckets(&mut self, a: u8, key: u64, buckets: JsValue) -> Result<(), JsError> {
        let buckets: Vec<WireBucket> = serde_wasm_bindgen::from_value(buckets)
            .map_err(|e| JsError::new(&format!("binnacle: not a list of buckets: {e}")))?;
        let buckets = buckets.into_iter().map(BucketKind::from).collect();
        self.grid.set_buckets(axis(a), Key(key), buckets);
        Ok(())
    }

    /// Whether the Table Source hides items of the axis.
    pub fn set_hide_support(&mut self, a: u8, hides: bool) {
        self.grid.set_hide_support(axis(a), hides);
    }

    /// The most hidden Keys the Table Source takes on the axis.
    pub fn set_hide_cap(&mut self, a: u8, cap: u32) {
        self.grid.set_hide_cap(axis(a), cap as usize);
    }

    /// `false` if the axis's hidden Keys would pass its cap, so nothing was
    /// hidden.
    pub fn hide(&mut self, a: u8, keys: &[u64]) -> bool {
        let keys: Vec<Key> = keys.iter().map(|&k| Key(k)).collect();
        self.grid.hide(axis(a), &keys).is_ok()
    }

    pub fn show(&mut self, a: u8, keys: &[u64]) {
        let keys: Vec<Key> = keys.iter().map(|&k| Key(k)).collect();
        self.grid.show(axis(a), &keys);
    }

    /// Whether axis `a` has a quick filter; see [`codes::quick_filter`].
    pub fn set_quick_filter_support(&mut self, a: u8, bits: u8) {
        self.grid
            .set_quick_filter_support(axis(a), codes::quick_filter(bits));
    }

    /// Sets the Find Query, shaped as `FindRequested` carries it, or closes
    /// find with `null`.
    pub fn set_find(&mut self, query: JsValue) -> Result<(), JsError> {
        let query: Option<WireFindQuery> =
            serde_wasm_bindgen::from_value(query).map_err(|e| JsError::new(&e.to_string()))?;
        self.grid.set_find(query.map(Into::into));
        Ok(())
    }

    /// Whether the Table Source finds; see [`codes::find`].
    pub fn set_find_support(&mut self, bits: u8) {
        self.grid.set_find_support(codes::find(bits));
    }

    pub fn find_next(&mut self) {
        self.grid.action(Action::FindNext);
    }

    pub fn find_previous(&mut self) {
        self.grid.action(Action::FindPrevious);
    }

    /// The answer to `FindStepRequested`: `{ row, col }`, or `null` for no
    /// match.
    pub fn find_stepped(&mut self, found: JsValue) -> Result<(), JsError> {
        let found: Option<WireFindMatch> =
            serde_wasm_bindgen::from_value(found).map_err(|e| JsError::new(&e.to_string()))?;
        self.grid.find_stepped(found.map(Into::into));
        Ok(())
    }

    /// The answer to `FindStepRequested` with a match inside groups: `{ row,
    /// col }` and the Keys of the Group Items it lies under on each axis,
    /// outermost first. The Grid opens each closed one and focuses the
    /// match once the View Spec is applied.
    pub fn find_stepped_within(
        &mut self,
        found: JsValue,
        rows: Vec<u64>,
        cols: Vec<u64>,
    ) -> Result<(), JsError> {
        let found: WireFindMatch =
            serde_wasm_bindgen::from_value(found).map_err(|e| JsError::new(&e.to_string()))?;
        let [rows, cols] = [rows, cols].map(|k| k.into_iter().map(Key).collect::<Vec<_>>());
        self.grid.find_stepped_within(found.into(), [&rows, &cols]);
        Ok(())
    }

    /// The answer to `Locate`; see [`codes::located`].
    pub fn located(&mut self, a: u8, key: u64, code: u8, position: f64) {
        self.grid
            .located(axis(a), Key(key), codes::located(code, position));
    }

    pub fn scroll(&mut self, dx: f32, dy: f32) {
        self.grid.action(Action::Scroll { dx, dy });
    }

    pub fn scroll_to(&mut self, a: u8, fraction: f64) {
        self.grid.action(Action::ScrollTo {
            axis: axis(a),
            fraction,
        });
    }

    /// A raw pointer event: `kind` and `button` as [`codes::pointer_kind`] and
    /// [`codes::button`], `modifiers` as [`codes::modifiers`], `clicks` the
    /// widget's own count.
    pub fn pointer(&mut self, kind: u8, x: f32, y: f32, button: u8, modifiers: u8, clicks: u32) {
        self.grid.pointer(PointerEvent {
            kind: codes::pointer_kind(kind),
            x,
            y,
            button: codes::button(button),
            modifiers: codes::modifiers(modifiers),
            clicks,
        });
    }

    pub fn set_border_grab(&mut self, grab: f32) {
        self.grid.set_border_grab(grab);
    }

    pub fn set_focus(&mut self, row: u64, col: u64) {
        self.grid.set_focus(Key(row), Key(col));
    }

    pub fn clear_size(&mut self, a: u8, key: u64) {
        self.grid.clear_size(axis(a), Key(key));
    }

    pub fn move_focus(&mut self, a: u8, by: u8, forward: bool, extend: bool) {
        self.grid.action(Action::MoveFocus {
            axis: axis(a),
            by: focus_step(by),
            forward,
            extend,
        });
    }

    /// Picks the item with `key` on `a`, as a Ctrl/Cmd-click on its header
    /// does.
    pub fn pick(&mut self, a: u8, key: u64) {
        self.grid.pick(axis(a), Key(key));
    }

    pub fn unpick(&mut self, a: u8, key: u64) {
        self.grid.unpick(axis(a), Key(key));
    }

    pub fn clear_picks(&mut self, a: u8) {
        self.grid.clear_picks(axis(a));
    }

    pub fn select_all(&mut self) {
        self.grid.action(Action::SelectAll);
    }

    pub fn select_column(&mut self) {
        self.grid.action(Action::SelectColumn);
    }

    pub fn select_row(&mut self) {
        self.grid.action(Action::SelectRow);
    }

    pub fn cancel(&mut self) {
        self.grid.action(Action::Cancel);
    }

    pub fn activate(&mut self) {
        self.grid.action(Action::Activate);
    }

    /// Declares the catalogue of Row Actions of `origin` (0 the Table
    /// Source, 1 the host): an array of `{ id, kind, label, help?, key?,
    /// picks?, confirm?, destructive?, default?, broken? }`.
    pub fn set_row_actions(&mut self, origin: u8, actions: JsValue) -> Result<(), JsError> {
        let actions: Vec<WireRowAction> = serde_wasm_bindgen::from_value(actions)
            .map_err(|e| JsError::new(&format!("binnacle: not a Row Action catalogue: {e}")))?;
        let actions = actions.into_iter().map(Into::into).collect();
        self.grid.set_row_actions(actions::origin(origin), actions);
        Ok(())
    }

    /// Answers a `RowActionsRequested` for `row` with `origin`'s part: an
    /// object from action id to `{ type: "available" }`, `{ type:
    /// "inapplicable", condition }` or `{ type: "broken", reason }`.
    pub fn row_actions_answered(
        &mut self,
        origin: u8,
        row: u64,
        answer: JsValue,
    ) -> Result<(), JsError> {
        let answer: BTreeMap<String, WireAvailability> = serde_wasm_bindgen::from_value(answer)
            .map_err(|e| JsError::new(&format!("binnacle: not a Row Action answer: {e}")))?;
        self.grid
            .row_actions_answered(actions::origin(origin), Key(row), actions::answers(answer));
        Ok(())
    }

    /// Opens the row menu on the focused row (`x`), or closes it if open.
    pub fn open_row_menu(&mut self) {
        self.grid.action(Action::OpenRowMenu);
    }

    /// Whether the row menu would not open: no catalogue, no focused row.
    pub fn refuses_row_menu(&self) -> bool {
        self.grid.refuses(&Action::OpenRowMenu)
    }

    pub fn close_row_menu(&mut self) {
        self.grid.close_row_menu();
    }

    /// Runs the open row menu's entry at `index`.
    pub fn choose_row_action(&mut self, index: u32) {
        self.grid.choose_row_action(index as usize);
    }

    /// The open row menu, or `null`: `{ row, cursor, answered, entries }`,
    /// each entry `{ id, kind, label, help, key, destructive, origin,
    /// availability }`.
    pub fn row_menu(&mut self) -> JsValue {
        let snapshot = self.grid.snapshot();
        to_js(&snapshot.row_menu().as_ref().map(WireRowMenu::from))
    }

    /// Sets the Action Mark of the row `row`: `{ type: "pending", progress?
    /// }` or `{ type: "failed", reason }`, or `null` to clear it.
    pub fn set_action_mark(&mut self, row: u64, mark: JsValue) -> Result<(), JsError> {
        let mark: Option<WireActionMark> = serde_wasm_bindgen::from_value(mark)
            .map_err(|e| JsError::new(&format!("binnacle: not an Action Mark: {e}")))?;
        self.grid.set_action_mark(Key(row), mark.map(Into::into));
        Ok(())
    }

    /// The Action Marks of the drawn rows: an array of `{ row, mark }`.
    pub fn action_marks(&mut self) -> JsValue {
        let snapshot = self.grid.snapshot();
        let marks: Vec<WireRowMark> = (snapshot.drawn(binnacle_core::Axis::Rows))
            .filter_map(|r| {
                let row = r.key?;
                let mark = snapshot.action_mark(row)?.into();
                Some(WireRowMark { row: row.0, mark })
            })
            .collect();
        to_js(&marks)
    }

    /// The Confirming prompt, or `null`: `{ label, destructive, targets,
    /// lines }`, each line filled by `cell(row, column)`, a target's text in
    /// the column a `{column}` of the confirm template names (a string, or
    /// `undefined` to leave it as written).
    pub fn row_confirm(&mut self, cell: &js_sys::Function) -> JsValue {
        let snapshot = self.grid.snapshot();
        let prompt = snapshot.row_confirm().map(|p| {
            WireRowConfirm::new(&p, |row, name| {
                let text = cell.call2(
                    &JsValue::NULL,
                    &JsValue::from(row.0),
                    &JsValue::from_str(name),
                );
                text.ok()?.as_string()
            })
        });
        to_js(&prompt)
    }

    /// The parameter form, or `null`: `{ label, params, fields, field,
    /// problems }`.
    pub fn row_form(&mut self) -> JsValue {
        to_js(
            &self
                .grid
                .snapshot()
                .row_form()
                .as_ref()
                .map(WireRowForm::from),
        )
    }

    /// Sets the text of the form's field `index`.
    pub fn fill_param(&mut self, index: usize, text: &str) {
        self.grid.fill_param(index, text);
    }

    /// Asks to fill the form's field `index` from the Subject Picker: emits
    /// `PickSubject` if it offers one, and holds the pick pending until
    /// `fill_param` or `pick_cancelled`.
    pub fn pick_subject(&mut self, index: usize) {
        self.grid.pick_subject(index);
    }

    /// Ends a pending pick with its field unchanged.
    pub fn pick_cancelled(&mut self) {
        self.grid.pick_cancelled();
    }

    /// Submits the form once every field holds a value of its type.
    pub fn submit_params(&mut self) {
        self.grid.submit_params();
    }

    /// Answers the Confirming prompt: yes runs the action once its targets'
    /// availability is answered again, no cancels it.
    pub fn confirm_row_action(&mut self, yes: bool) {
        self.grid.confirm_row_action(yes);
    }

    /// The Copy Action (Ctrl/Cmd+C): `CopyRequested` for the range, or the
    /// focused cell.
    pub fn copy(&mut self) {
        self.grid.action(Action::Copy);
    }

    pub fn begin_edit(&mut self) {
        self.grid.action(Action::BeginEdit);
    }

    /// The widget opened its editor on the cell with `row` and `col`.
    pub fn edit_started(&mut self, row: u64, col: u64) {
        self.grid.edit_started(Key(row), Key(col));
    }

    /// The widget closed its editor; `end` as [`codes::edit_end`].
    pub fn edit_ended(&mut self, end: u8) {
        self.grid.edit_ended(codes::edit_end(end));
    }

    /// Scrolls `a` the least distance that shows the item at `position`.
    pub fn reveal(&mut self, a: u8, position: f64) {
        self.grid.reveal(axis(a), codes::position(position));
    }

    /// Scrolls `a` so the item at `position` starts the body.
    pub fn scroll_to_item(&mut self, a: u8, position: f64) {
        self.grid.scroll_to_item(axis(a), codes::position(position));
    }

    /// Scrolls `a` to the item with `key` as `align` says
    /// ([`codes::align`]), asking the Table Source where it is with
    /// `Locate` if the Window lacks it.
    pub fn reveal_key(&mut self, a: u8, key: u64, align: u8) {
        self.grid.reveal_key(axis(a), Key(key), codes::align(align));
    }

    /// What a plain click selects; `unit` as [`codes::selection_unit`].
    pub fn set_selection_unit(&mut self, unit: u8) {
        self.grid.set_selection_unit(codes::selection_unit(unit));
    }

    /// Whether the Table Source can move the items of `a` now.
    pub fn set_movable(&mut self, a: u8, movable: bool) {
        self.grid.set_movable(axis(a), movable);
    }

    /// Places `keys` first on `a`, in that order, as a restored Layout's
    /// order asks: their move to Position 0 unless the Window shows them in
    /// place; returns whether it asks for one (see
    /// [`binnacle_core::Grid::arrange`]).
    pub fn arrange(&mut self, a: u8, keys: &[u64]) -> bool {
        let keys: Vec<Key> = keys.iter().map(|&k| Key(k)).collect();
        self.grid.arrange(axis(a), keys)
    }

    /// The Keys placed first on `a`, in order: a restored order and the
    /// moves since (see [`binnacle_core::Grid::arranged`]).
    pub fn arranged(&self, a: u8) -> Vec<u64> {
        self.grid.arranged(axis(a)).iter().map(|k| k.0).collect()
    }

    /// The answer to a `MoveRequested`: `undefined` once the items moved,
    /// else the reason the Table Source refused.
    pub fn move_answered(&mut self, refusal: Option<String>) {
        self.grid.move_answered(refusal);
    }

    /// What a click on a header of `a` does; `click` as
    /// [`codes::header_click`].
    pub fn set_header_click(&mut self, a: u8, click: u8) {
        self.grid
            .set_header_click(axis(a), codes::header_click(click));
    }

    pub fn scroll_by(&mut self, a: u8, items: f64) {
        self.grid.action(Action::ScrollBy {
            axis: axis(a),
            items: items as i64,
        });
    }

    /// Test only: a Grid in one of the states [`testing::SCENARIOS`] names.
    pub fn debug_scenario(name: &str) -> WebGrid {
        WebGrid {
            grid: testing::scenario(name),
            encoded: Encoded::default(),
        }
    }

    /// Test only: lays out the frame like [`WebGrid::snapshot`] and returns
    /// `{ numbers, keys, dump }`, the dump built from the same Snapshot.
    pub fn debug_frame(&mut self) -> JsValue {
        let s = self.grid.snapshot();
        encode(&s, &mut self.encoded);
        #[derive(Serialize)]
        struct Frame<'a> {
            numbers: &'a [f64],
            keys: &'a [u64],
            dump: testing::Dump,
        }
        to_js(&Frame {
            numbers: &self.encoded.numbers,
            keys: &self.encoded.keys,
            dump: testing::dump(&s),
        })
    }
}

/// Test only: the names [`WebGrid::debug_scenario`] takes.
#[wasm_bindgen]
pub fn debug_scenarios() -> Vec<String> {
    testing::SCENARIOS.map(String::from).to_vec()
}

/// Test only: the Change Notice [`WebGrid::notify`] makes of `code`, `a` and
/// `b`, as Rust prints it.
#[wasm_bindgen]
pub fn debug_notice(code: u8, a: f64, b: f64) -> String {
    format!("{:?}", codes::notice(code, a, b))
}

/// A View Spec from JS, shaped as `ViewRequested` carries it.
fn view_spec(spec: JsValue) -> Result<binnacle_core::ViewSpec, JsError> {
    let spec: WireViewSpec =
        serde_wasm_bindgen::from_value(spec).map_err(|e| JsError::new(&e.to_string()))?;
    Ok(spec.into())
}

fn condition(condition: JsValue) -> Result<binnacle_core::Condition, JsError> {
    let condition: WireCondition =
        serde_wasm_bindgen::from_value(condition).map_err(|e| JsError::new(&e.to_string()))?;
    condition
        .into_core()
        .ok_or_else(|| JsError::new("a condition of a kind binnacle does not know"))
}

/// Test only: one of every View Edit, as `ViewRequested` carries them.
#[wasm_bindgen]
pub fn debug_every_view_edit() -> JsValue {
    to_js(&testing::every_view_edit())
}

/// Test only: one of every Effect, as [`WebGrid::poll_effects`] returns them.
#[wasm_bindgen]
pub fn debug_every_effect() -> JsValue {
    to_js(&testing::every_effect())
}

/// A value from JS: `{ field, aggregate, params? }`.
fn aggregate_value(value: JsValue) -> Result<AggregateValue, JsError> {
    let v: WireAggregateValue = serde_wasm_bindgen::from_value(value)
        .map_err(|e| JsError::new(&format!("binnacle: not a value: {e}")))?;
    Ok(AggregateValue::from(v))
}
