//! What a user does to a chart and what a host sets on it: focus, hover,
//! picks and slices, activation, and the filter wiring.

use binnacle_core::{
    Action, Axis, Condition, ConditionTree, DrillDown, FilterSpec, FocusStep, Key, Located,
    Position, Value as Listed,
};
use binnacle_format::{FormatOptions, Role, Value, format_stable};

use super::{Chart, ChartEffect, window_row};
use crate::filter::{bind, rows_filter};
use crate::snapshot::{ChartSummary, MarkId, Paint, SummarySeries, Tooltip, TooltipRow};
use crate::spec::ChartSpec;

/// Where focus is: a band by Position and, once a Window holds it, Key; a
/// column by index and, once the columns are read, Key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Focus {
    pub position: Position,
    pub key: Option<Key>,
    pub column: usize,
    pub series: Option<Key>,
}

impl Focus {
    pub fn mark(&self) -> Option<MarkId> {
        Some(MarkId {
            key: self.key?,
            series: self.series?,
        })
    }
}

/// What a value pending shows as in a tooltip or the summary.
const PENDING: &str = "…";

impl Chart {
    /// Binds the variable `bind.<name>` in the chart's filter to `value`,
    /// or unbinds it for `None`. A chart with a variable unbound is
    /// unavailable, and asks for nothing until it is bound.
    pub fn set_binding(&mut self, name: &str, value: Option<Listed>) {
        match value {
            Some(value) => self.bindings.insert(name.to_owned(), value),
            None => self.bindings.remove(name),
        };
        self.request_view();
    }

    /// The linked view's applied filter, ANDed with the chart's own. The
    /// host sets it again whenever the linked view's filter changes.
    pub fn set_linked_filter(&mut self, conditions: Vec<Condition>) {
        self.linked = conditions;
        self.request_view();
    }

    /// The source's row picks, as the host keeps one set per source and
    /// pushes it to every view. Setting them emits nothing.
    pub fn set_picks(&mut self, keys: Vec<Key>) {
        self.picks = keys;
    }

    /// The source's row picks as the chart holds them.
    pub fn picks(&self) -> &[Key] {
        &self.picks
    }

    /// The chart's slice selection: the aggregated marks picked, by Key.
    pub fn slices(&self) -> &[MarkId] {
        &self.slices
    }

    /// The focused mark, once its Keys are known.
    pub fn focus(&self) -> Option<MarkId> {
        match self.applied.continuous() {
            true => self.mark_focus.map(|f| f.mark),
            false => self.focus.and_then(|f| f.mark()),
        }
    }

    /// The unbound variables of the chart's filter, by name.
    pub fn unbound(&self) -> &[String] {
        &self.unbound
    }

    /// Asks for the View Spec the chart now needs, if it differs from the
    /// last asked for: its Grouping, with the linked view's conditions and
    /// its own bound filter as the rows filter.
    pub(super) fn request_view(&mut self) {
        let bound = bind(self.applied.own_filter(), &self.bindings);
        self.unbound = bound.unbound;
        if !self.unbound.is_empty() || !self.unavailable.is_empty() {
            return;
        }
        let mut spec = self.applied.view_spec();
        if let Some(w) = self.pixel_width() {
            // Pixel-wide buckets: a Grouping where the raw series sorts.
            spec = binnacle_core::ViewSpec {
                grouping: self.pixel_grouping(w),
                ..Default::default()
            };
        } else if spec.grouping.is_some() {
            spec.grouping = self.current_grouping();
        }
        // A colour source groups each series' columns by its colours too,
        // the level after the series, so a column's path carries both.
        if let (Some((field, color)), Some(g)) = (self.color_source(), spec.grouping.as_mut())
            && let Some(at) = g
                .col_levels
                .iter()
                .position(|l| super::is_level_of(l, field))
        {
            g.col_levels
                .insert(at + 1, binnacle_core::Level::field(color));
        }
        let mut own = bound.filter;
        let range = self.range_condition();
        if !range.is_empty() {
            let mut conditions = own.conditions.conditions().to_vec();
            conditions.extend(range);
            own = FilterSpec::default().with_conditions(ConditionTree::from(conditions));
        }
        spec.rows.filter = rows_filter(&self.linked, own);
        // While unavailable the chart asks for nothing, so the host's view
        // is still the last one asked for: a binding that comes back to
        // the same value needs no new request.
        if self.requested.as_ref() != Some(&spec) {
            self.requested = Some(spec.clone());
            self.effects
                .push_back(ChartEffect::ViewRequested(Box::new(spec)));
        }
    }

    /// The Table Source's own live row count, where the host has one (a
    /// Described Table's `Count`), for a stat that counts every row: a
    /// count with no field, no filter of its own and no linked filter.
    /// `None` returns the stat to the count the Grouping gives.
    pub fn set_source_count(&mut self, count: Option<u64>) {
        self.source_count = count.map(Value::UInt);
    }

    /// The source count, if the stat may show it.
    fn counted(&self) -> Option<&Value> {
        let ChartSpec::Stat(stat) = &self.applied else {
            return None;
        };
        let whole = stat.value.aggregate == "count"
            && stat.value.field.is_none()
            && stat.filter == FilterSpec::default()
            && self.linked.is_empty();
        whole.then_some(self.source_count.as_ref()).flatten()
    }

    /// Every mark drawn, with the rect it answers the pointer in and its
    /// paint: a bar, a bar gauge's track, a ring's bounds.
    fn drawn(&self) -> Vec<(MarkId, binnacle_core::Rect, Paint)> {
        if self.applied.continuous() {
            return self.continuous_drawn();
        }
        if matches!(self.applied, ChartSpec::StateTimeline(_)) {
            return self.timeline_drawn();
        }
        let vertical = self.geometry.as_ref().is_some_and(|g| g.vertical);
        let tracks = vertical && self.tracks.len() == self.bars.len();
        let bars = self.bars.iter().enumerate().map(|(i, b)| {
            let rect = if tracks { self.tracks[i] } else { b.rect };
            (b.id(), rect, b.paint)
        });
        let arcs = (self.arcs.iter()).map(|a| (a.id(), a.bounds(), a.paint));
        bars.chain(arcs).collect()
    }

    /// The mark nearest the point (`x`, `y`) in the plot, by its distance
    /// from each mark drawn (a scan, over at most `MAX_SERIES` marks a band
    /// in view); `None` outside the plot or with no marks. Any
    /// point in the plot has a nearest mark, so a pointer over the empty
    /// space above a short bar, or between bands, still shows a tooltip.
    pub fn hit(&self, x: f32, y: f32) -> Option<MarkId> {
        let p = self.geometry.as_ref()?.plot;
        if x < p.x || x >= p.x + p.width || y < p.y || y >= p.y + p.height {
            return None;
        }
        if self.applied.continuous() {
            return self.continuous_hit(x, y);
        }
        let distance = |r: &binnacle_core::Rect| {
            let dx = (r.x - x).max(x - (r.x + r.width)).max(0.0);
            let dy = (r.y - y).max(y - (r.y + r.height)).max(0.0);
            dx * dx + dy * dy
        };
        (self.drawn().into_iter())
            .min_by(|a, b| distance(&a.1).total_cmp(&distance(&b.1)))
            .map(|m| m.0)
    }

    /// The pointer moved to (`x`, `y`), or left the chart for `None`: the
    /// mark nearest it is hovered.
    pub fn hover(&mut self, at: Option<(f32, f32)>) {
        self.hovered = at.and_then(|(x, y)| self.hit(x, y));
    }

    /// A semantic input, as the Grid's keymap maps keys: a focus move along
    /// the band axis (the columns, or the rows where the bands run down, as
    /// a bar gauge's do) steps between bands, along the other between
    /// series, and to an edge (Home or End, on either axis) to the first or
    /// last band; Space (`TypeText(" ")`) picks, Activate activates, Cancel
    /// clears picks. The row menu opens only on a raw mark, so
    /// `OpenRowMenu` does nothing on bars. With nothing focused, the first
    /// move focuses the first band in view whatever its direction, and an
    /// edge move goes on to that edge. While a `Locate` is out, moves and
    /// Activate are dropped.
    /// Activate also does nothing until the focused band's label is in the
    /// Window, since a Drill-Down Spec lists it.
    ///
    /// On a continuous axis, a move along x steps between a series' marks
    /// and one across between series, to the mark nearest on x; with
    /// shift (`extend`) a move along x pans. Space picks a raw mark's row
    /// and toggles any other's slice, `x` (`OpenRowMenu`) asks for a raw
    /// mark's row menu, and a time series takes `+` and `-` to zoom about
    /// the focused mark (or the middle) and `0` to return live.
    pub fn action(&mut self, action: &Action) {
        let continuous = self.applied.continuous();
        let busy = !self.unbound.is_empty();
        if matches!(self.applied, ChartSpec::StateTimeline(_)) {
            return self.timeline_scroll(action);
        }
        match action {
            Action::MoveFocus {
                axis,
                by,
                forward,
                extend,
            } if continuous => self.move_mark_focus(*axis == Axis::Rows, *by, *forward, *extend),
            Action::MoveFocus {
                axis, by, forward, ..
            } => self.move_focus(*axis, *by, *forward),
            Action::TypeText(t) if t == " " && continuous && !busy => self.pick_mark(),
            Action::TypeText(t) if t == " " => self.pick(),
            Action::TypeText(t) if continuous => {
                self.time_key(t);
            }
            Action::Activate if continuous && !busy => self.activate_mark(),
            Action::Activate => self.activate(),
            Action::OpenRowMenu if continuous && !busy => self.mark_row_menu(),
            Action::Cancel => self.clear_picks(),
            _ => {}
        }
    }

    fn move_focus(&mut self, axis: Axis, by: FocusStep, forward: bool) {
        let count = self.bands.measure().count();
        let columns = self.cols.keys.len();
        // While a `Locate` is out, focus's Position is the old Window's:
        // a step from it would start from another band.
        if count == 0 || columns == 0 || self.locating.is_some() {
            return;
        }
        let first = (self.bands.strip().iter())
            .find(|i| i.key.is_some())
            .map_or(0, |i| i.position);
        let mut focus = match self.focus {
            Some(focus) => focus,
            // The first move focuses the first band in view; a move to an
            // edge goes on to it.
            None if by == FocusStep::Edge => Focus {
                position: first,
                key: None,
                column: 0,
                series: None,
            },
            None => return self.set_focus(first, 0),
        };
        let step = |at: u64, by: u64, last: u64| match forward {
            true => at.saturating_add(by).min(last),
            false => at.saturating_sub(by),
        };
        let vertical = self.geometry.as_ref().is_some_and(|g| g.vertical);
        let along = axis == if vertical { Axis::Rows } else { Axis::Cols };
        match (along, by) {
            (_, FocusStep::Edge) => focus.position = if forward { count - 1 } else { 0 },
            (true, FocusStep::Item) => {
                focus.position = step(focus.position, 1, count - 1);
            }
            (true, FocusStep::Page) => {
                let page = (self.bands.strip().len() as u64).max(1);
                focus.position = step(focus.position, page, count - 1);
            }
            (false, _) => {
                focus.column = step(focus.column as u64, 1, columns as u64 - 1) as usize;
            }
        }
        self.set_focus(focus.position, focus.column);
    }

    fn set_focus(&mut self, position: Position, column: usize) {
        self.locating = None;
        self.focus = Some(Focus {
            position,
            key: self.bands.measure().key_at(position),
            column,
            series: self.cols.keys.get(column).copied(),
        });
        self.bands.reveal(position);
    }

    /// Keeps focus on its band by Key through a new Window. A focused Key
    /// the Window lacks is asked for with `Locate`; until the answer the
    /// focus waits, drawn on no bar.
    pub(super) fn refocus_bands(&mut self) {
        let m = self.bands.measure();
        let Some(focus) = self.focus.as_mut() else {
            return;
        };
        if m.count() == 0 {
            return;
        }
        match focus.key {
            Some(k) => match m.position_of(k) {
                // A Window that holds the band ends any wait for `located`,
                // whose late answer is then ignored.
                Some(at) => {
                    focus.position = at;
                    self.locating = None;
                }
                None if self.locating != Some(k) => {
                    self.locating = Some(k);
                    self.effects.push_back(ChartEffect::Locate(k));
                }
                None => {}
            },
            None => focus.key = m.key_at(focus.position.min(m.count() - 1)),
        }
    }

    /// The source's answer to `Locate`: focus follows its band there, or,
    /// with the band gone, moves to the nearest on x, the source's
    /// suggestion or else the band now at its Position.
    pub fn located(&mut self, key: Key, at: Located) {
        if self.locating != Some(key) {
            return;
        }
        self.locating = None;
        let count = self.bands.measure().count();
        let Some(focus) = self.focus.as_mut().filter(|f| f.key == Some(key)) else {
            return;
        };
        if count == 0 {
            return;
        }
        let position = match at {
            // Found keeps the Key: the band at `p` is the focused one, and
            // the next Window gives focus its Key again from there.
            Located::Found(p) => p,
            Located::Gone { suggest } => {
                focus.key = None;
                suggest.unwrap_or(focus.position)
            }
        };
        focus.position = position.min(count - 1);
        if focus.key.is_none() {
            focus.key = self.bands.measure().key_at(focus.position);
        }
        self.bands.reveal(focus.position);
    }

    /// Keeps focus on its series by Key through new columns, else on the
    /// column now at its index.
    pub(super) fn refocus_columns(&mut self) {
        let keys = &self.cols.keys;
        let Some(focus) = self.focus.as_mut() else {
            return;
        };
        if keys.is_empty() {
            return;
        }
        match focus.series.and_then(|k| keys.iter().position(|&c| c == k)) {
            Some(at) => focus.column = at,
            None => {
                focus.column = focus.column.min(keys.len() - 1);
                focus.series = Some(keys[focus.column]);
            }
        }
    }

    /// Space: a bar is an aggregated mark, so picking it toggles its slice.
    fn pick(&mut self) {
        // An unavailable chart draws no marks, so there is nothing in view
        // to pick. While a `Locate` is out, focus still holds the band's
        // Key, so the pick goes to the band the user was on.
        if !self.unbound.is_empty() {
            return;
        }
        let Some(mark) = self.focus() else { return };
        match self.slices.iter().position(|&m| m == mark) {
            Some(i) => {
                self.slices.remove(i);
            }
            None => self.slices.push(mark),
        }
        self.effects
            .push_back(ChartEffect::SlicesChanged(self.slices.clone()));
    }

    /// Esc: clears the slices and the row picks, telling the host of each
    /// that changed.
    fn clear_picks(&mut self) {
        if !self.slices.is_empty() {
            self.slices.clear();
            self.effects
                .push_back(ChartEffect::SlicesChanged(Vec::new()));
        }
        if !self.picks.is_empty() {
            self.picks.clear();
            self.effects
                .push_back(ChartEffect::PicksChanged(Vec::new()));
        }
    }

    /// Enter on a bar: `Activated` with the Drill-Down Spec of the rows it
    /// aggregates, once its labels are known.
    fn activate(&mut self) {
        let (Some(mark), Some(focus)) = (self.focus(), self.focus) else {
            return;
        };
        // An unavailable chart's requested View Spec is the last it could
        // ask for, not the filters now in force; and while a `Locate` is
        // out, focus's Position may hold another band, whose label the
        // drill-down would take.
        if !self.unbound.is_empty() || self.locating.is_some() {
            return;
        }
        if let Some(drill_down) = self.drill_down(focus) {
            self.effects
                .push_back(ChartEffect::Activated { mark, drill_down });
        }
    }

    /// The conditions in force (the linked view's and the chart's own,
    /// bound), then a OneOf for the band's category and the column's
    /// series, as a Summary Item's cell drills down.
    fn drill_down(&self, focus: Focus) -> Option<DrillDown> {
        let row = focus
            .position
            .checked_sub(self.bands.measure().window_start())?;
        let band = self.labels.get(row as usize)?.as_ref()?;
        let mut conditions = (self.requested.as_ref())
            .map(|s| s.rows.filter.conditions.conditions().to_vec())
            .unwrap_or_default();
        if let Some(category) = self.applied.category() {
            conditions.push(Condition::one_of(category, vec![self.listed(band)]));
        }
        if let Some(series) = self.applied.series() {
            let label = self.cols.labels.get(focus.column)?.as_ref()?;
            conditions.push(Condition::one_of(series, vec![self.listed(label)]));
        }
        Some(DrillDown::new(conditions))
    }

    /// A group value as a condition lists it: a blank for null, else its
    /// text, which is the Table Source's own text form for the group
    /// values a pump reads off its paths. A value that is not text is
    /// listed as its Stable Text, the form filters read (CONTEXT.md), so a
    /// OneOf on a number or date group matches the source's own cells.
    pub(super) fn listed(&self, value: &Value) -> Listed {
        match value {
            Value::Null => Listed::Blank,
            Value::Text(t) => Listed::Text(t.clone()),
            other => Listed::Text(
                format_stable(
                    other,
                    None,
                    Role::None,
                    &FormatOptions::default(),
                    &self.ctx(),
                )
                .text,
            ),
        }
    }

    /// The spec's `m`th value as Stable Text in its own unit.
    pub(super) fn value_text(&self, value: Option<&Value>, m: usize) -> String {
        match value {
            Some(v) => {
                let unit = self.measure_unit(m);
                let options = FormatOptions::default();
                format_stable(v, unit.as_deref(), Role::None, &options, &self.ctx()).text
            }
            None => PENDING.to_owned(),
        }
    }

    /// Which of the spec's values column `col` shows: the values level is
    /// innermost.
    pub(super) fn measure_of(&self, col: usize) -> usize {
        col % self.applied.values().len().max(1)
    }

    /// The value held where band row `row` of the Window meets column `col`.
    pub(super) fn held(&self, row: usize, col: usize) -> Option<&Value> {
        if let Some(count) = self.counted() {
            return Some(count);
        }
        self.values
            .get(row * self.width() + col)
            .and_then(Option::as_ref)
    }

    /// The tooltip for the hovered mark, else the focused one, if drawn.
    pub(super) fn tooltip_model(&self) -> Option<Tooltip> {
        if self.applied.continuous() {
            return self.continuous_tooltip();
        }
        if matches!(self.applied, ChartSpec::StateTimeline(_)) {
            return self.timeline_tooltip();
        }
        let drawn = self.drawn();
        let find = |m: Option<MarkId>| drawn.iter().find(|d| Some(d.0) == m);
        let &(mark, rect, paint) = find(self.hovered).or_else(|| find(self.focus()))?;
        let m = self.bands.measure();
        let row = window_row(m.position_of(mark.key)?, m.window_start())?;
        let col = self.cols.keys.iter().position(|&k| k == mark.series)?;
        let title = self.band_label(row);
        let row_text = TooltipRow {
            figures: Vec::new(),
            paint,
            title: self.legend_text(col),
            value: self.value_text(self.held(row, col), self.measure_of(col)),
        };
        Some(Tooltip {
            mark,
            anchor: (rect.x + rect.width / 2.0, rect.y),
            title,
            rows: vec![row_text],
        })
    }

    /// Every column with the values of the bands in the Window that have
    /// come with their labels.
    pub(super) fn summary_model(&self) -> ChartSummary {
        if self.applied.continuous() {
            return self.continuous_summary();
        }
        if matches!(self.applied, ChartSpec::StateTimeline(_)) {
            return self.timeline_summary();
        }
        let series = (0..self.cols.keys.len())
            .map(|c| SummarySeries {
                title: self.legend_text(c),
                paint: self.paints_of(self.cols.keys[c]),
                values: (self.labels.iter().enumerate())
                    .filter_map(|(r, label)| {
                        label.as_ref()?;
                        let text = self.value_text(self.held(r, c), self.measure_of(c));
                        Some((self.band_label(r), text))
                    })
                    .collect(),
            })
            .collect();
        ChartSummary { series }
    }
}
