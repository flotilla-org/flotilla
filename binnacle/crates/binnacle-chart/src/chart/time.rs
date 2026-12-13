//! What a user does to a chart on a continuous axis, and the host's time
//! window: focus along x and between series, nearest-x hits and tooltips,
//! row picks on raw marks, and zoom, pan, pause and the live return.

use binnacle_core::{Comparison, Condition, DrillDown, FocusStep, Key, Rect, Scalar};

use super::series::{Datum, Line, at_ms, shows};
use super::{Chart, ChartEffect, Geometry};
use crate::snapshot::{ChartSummary, MarkId, Paint, SummarySeries, Tooltip, TooltipRow};
use crate::spec::{ChartSpec, TimeWindow};

/// The narrowest span a time series zooms to, in milliseconds.
const MIN_SPAN: f64 = 1000.0;

/// The widest, about 30,000 years.
const MAX_SPAN: f64 = 1e15;

/// Focus on a continuous axis: a mark by Key, and where it was along x,
/// for the nearest mark when its Key goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MarkFocus {
    pub mark: MarkId,
    pub x: f64,
}

impl Chart {
    /// The window the host sets, as the chart's default (`None` shows every
    /// row): the chart shows it at once, live or not, and emits nothing.
    /// This is the spec's host `set_window`; [`Chart::set_window`] is taken
    /// by the Windows of Keys a host fills.
    pub fn set_time_window(&mut self, window: Option<TimeWindow>) {
        self.time.default = window;
        self.time.window = window;
        self.want_range();
    }

    /// The window shown: the default, or one the user zoomed, panned or
    /// paused to.
    pub fn time_window(&self) -> Option<TimeWindow> {
        self.time.window
    }

    /// Whether the chart shows another window than its default.
    pub fn paused(&self) -> bool {
        self.time.window != self.time.default
    }

    /// Freezes a live window where it is now.
    pub fn pause(&mut self) {
        if let Some(window @ TimeWindow::Last(_)) = self.time.window {
            let (from, to) = self.window_range(&window);
            self.show(Some(TimeWindow::Range {
                from: at_ms(from),
                to: at_ms(to),
            }));
        }
    }

    /// Returns to the default window (`0`, or a Live control).
    pub fn live(&mut self) {
        self.show(self.time.default);
    }

    /// Shows `window` at the user's hand, telling the host.
    fn show(&mut self, window: Option<TimeWindow>) {
        if window == self.time.window {
            return;
        }
        self.time.window = window;
        self.effects.push_back(ChartEffect::WindowChanged(window));
        self.want_range();
    }

    /// The range along x a time series shows, if it lies on one.
    fn shown_range(&self) -> Option<(f64, f64)> {
        let g = self.geometry.as_ref()?;
        matches!(self.applied, ChartSpec::TimeSeries(_))
            .then_some(g.domain)
            .flatten()
    }

    /// Shows `from..to`, fixed, within the spans a chart zooms to.
    fn show_range(&mut self, from: f64, to: f64) {
        let (from, to) = if to < from { (to, from) } else { (from, to) };
        let mid = (from + to) / 2.0;
        let half = (to - from).clamp(MIN_SPAN, MAX_SPAN) / 2.0;
        self.show(Some(TimeWindow::Range {
            from: at_ms(mid - half),
            to: at_ms(mid + half),
        }));
    }

    /// Zooms a time series about `x` across the surface by `factor` (below
    /// one zooms in), as a wheel or pinch does; this pauses it.
    pub fn zoom(&mut self, x: f32, factor: f32) {
        let (Some((lo, hi)), Some(g)) = (self.shown_range(), self.geometry.as_ref()) else {
            return;
        };
        if !(factor.is_finite() && factor > 0.0) {
            return;
        }
        let at = Self::x_of(g, x.clamp(g.plot.x, g.plot.x + g.plot.width)).unwrap_or(lo);
        let f = f64::from(factor);
        self.show_range(at - (at - lo) * f, at + (hi - at) * f);
    }

    /// Pans a time series by `dx` in host units across the plot (a
    /// shift-wheel): forward in time for a positive `dx`. This pauses it.
    pub fn pan(&mut self, dx: f32) {
        let (Some((lo, hi)), Some(g)) = (self.shown_range(), self.geometry.as_ref()) else {
            return;
        };
        let by = (hi - lo) * f64::from(dx / g.plot.width.max(f32::MIN_POSITIVE));
        if by.is_finite() {
            self.show_range(lo + by, hi + by);
        }
    }

    /// A drag across the plot from `x0` to `x1` ended: a time series zooms
    /// to that span and pauses.
    pub fn zoom_to(&mut self, x0: f32, x1: f32) {
        let Some(g) = self.geometry.as_ref() else {
            return;
        };
        let wide = (x1 - x0).abs() * self.surface.dots_x;
        if self.shown_range().is_none() || !wide.is_finite() || wide < 1.0 {
            return;
        }
        let (Some(a), Some(b)) = (Self::x_of(g, x0), Self::x_of(g, x1)) else {
            return;
        };
        self.show_range(a, b);
    }

    /// A shift-drag across the plot from `x0` to `x1` ended: every mark
    /// in that span is picked, its row on a raw series (replacing the
    /// source's picks) and its slice on any other.
    pub fn pick_range(&mut self, x0: f32, x1: f32) {
        let Some(g) = self.geometry.clone() else {
            return;
        };
        if !self.applied.continuous() || !self.unbound.is_empty() {
            return;
        }
        let (Some(a), Some(b)) = (Self::x_of(&g, x0), Self::x_of(&g, x1)) else {
            return;
        };
        let (a, b) = (a.min(b), a.max(b));
        let lines = self.lines();
        let inside = |d: &Datum| d.end >= a && d.x <= b && d.y().is_some();
        if self.raw.is_some() {
            let mut seen = std::collections::HashSet::new();
            let picks: Vec<Key> = (lines.iter().flat_map(|l| l.data.iter()))
                .filter(|d| inside(d) && seen.insert(d.key))
                .map(|d| d.key)
                .collect();
            self.picks = picks.clone();
            self.effects.push_back(ChartEffect::PicksChanged(picks));
        } else {
            self.slices = (lines.iter())
                .flat_map(|l| {
                    (l.data.iter().filter(|d| inside(d))).map(|d| MarkId {
                        key: d.key,
                        series: l.key,
                    })
                })
                .collect();
            self.effects
                .push_back(ChartEffect::SlicesChanged(self.slices.clone()));
        }
    }

    /// The points shown of each line, as (line, datum) indices, in order.
    fn shown_points(&self, lines: &[Line], g: &Geometry) -> Vec<Vec<usize>> {
        let Some((lo, hi)) = g.domain else {
            return vec![Vec::new(); lines.len()];
        };
        let closed = self.closed_domain();
        (lines.iter())
            .map(|l| {
                (l.data.iter().enumerate())
                    .filter(|(_, d)| shows(d, lo, hi, closed) && d.y().is_some())
                    .map(|(i, _)| i)
                    .collect()
            })
            .collect()
    }

    /// Keeps focus on its mark by Key, else moves it to the mark nearest
    /// where it was on x in its series (or the first series).
    pub(super) fn refocus_marks(&mut self, lines: &[Line], g: &Geometry) {
        let Some(focus) = self.mark_focus else { return };
        let shown = self.shown_points(lines, g);
        let li = (lines.iter())
            .position(|l| l.key == focus.mark.series)
            .unwrap_or(0);
        let Some(line) = lines.get(li) else { return };
        let held = shown[li].iter().map(|&i| &line.data[i]);
        if let Some(d) = held.clone().find(|d| d.key == focus.mark.key) {
            self.mark_focus = Some(MarkFocus { x: d.x, ..focus });
            return;
        }
        let nearest = held.min_by(|a, b| (a.x - focus.x).abs().total_cmp(&(b.x - focus.x).abs()));
        if let Some(d) = nearest {
            self.mark_focus = Some(MarkFocus {
                mark: MarkId {
                    key: d.key,
                    series: line.key,
                },
                x: d.x,
            });
        }
    }

    /// A focus move on a continuous axis: along x within the focused
    /// series (shift pans instead), across between series to the mark
    /// nearest on x.
    pub(super) fn move_mark_focus(
        &mut self,
        across: bool,
        by: FocusStep,
        forward: bool,
        extend: bool,
    ) {
        let Some(g) = self.geometry.clone() else {
            return;
        };
        if !across && extend {
            if let Some((lo, hi)) = self.shown_range() {
                let by = (hi - lo) / 10.0 * if forward { 1.0 } else { -1.0 };
                self.show_range(lo + by, hi + by);
            }
            return;
        }
        let lines = self.lines();
        let shown = self.shown_points(&lines, &g);
        let at = |li: usize, i: usize| MarkFocus {
            mark: MarkId {
                key: lines[li].data[i].key,
                series: lines[li].key,
            },
            x: lines[li].data[i].x,
        };
        let Some(first) = shown.iter().position(|s| !s.is_empty()) else {
            return;
        };
        let Some(focus) = self.mark_focus else {
            let points = &shown[first];
            let i = match (by, forward) {
                (FocusStep::Edge, true) => points[points.len() - 1],
                _ => points[0],
            };
            self.mark_focus = Some(at(first, i));
            return;
        };
        let li = (lines.iter())
            .position(|l| l.key == focus.mark.series)
            .unwrap_or(first);
        let nearest = |li: usize, x: f64| {
            (shown[li].iter().copied()).min_by(|&a, &b| {
                let (da, db) = (lines[li].data[a].x - x, lines[li].data[b].x - x);
                da.abs().total_cmp(&db.abs())
            })
        };
        if across {
            let candidates: Vec<usize> =
                (0..lines.len()).filter(|&l| !shown[l].is_empty()).collect();
            let here = candidates.iter().position(|&l| l == li).unwrap_or(0);
            let to = match (by, forward) {
                (FocusStep::Edge, true) => candidates.len() - 1,
                (FocusStep::Edge, false) => 0,
                (_, true) => (here + 1).min(candidates.len() - 1),
                (_, false) => here.saturating_sub(1),
            };
            let l = candidates[to];
            if let Some(i) = nearest(l, focus.x) {
                self.mark_focus = Some(at(l, i));
            }
            return;
        }
        let points = &shown[li];
        if points.is_empty() {
            return;
        }
        let here = (points.iter())
            .position(|&i| lines[li].data[i].key == focus.mark.key)
            .or_else(|| nearest(li, focus.x).and_then(|n| points.iter().position(|&i| i == n)))
            .unwrap_or(0);
        let last = points.len() - 1;
        let page = (points.len() / 10).max(1);
        let to = match (by, forward) {
            (FocusStep::Edge, true) => last,
            (FocusStep::Edge, false) => 0,
            (FocusStep::Page, true) => (here + page).min(last),
            (FocusStep::Page, false) => here.saturating_sub(page),
            (_, true) => (here + 1).min(last),
            (_, false) => here.saturating_sub(1),
        };
        self.mark_focus = Some(at(li, points[to]));
    }

    /// Every mark drawn on a continuous axis, with the rect it answers the
    /// pointer in (a point's is its spot) and its paint.
    pub(super) fn continuous_drawn(&self) -> Vec<(MarkId, Rect, Paint)> {
        let points = self.points.iter().map(|p| {
            let rect = Rect {
                x: p.x,
                y: p.y,
                width: 0.0,
                height: 0.0,
            };
            (p.id(), rect, p.paint)
        });
        let bars = self.bars.iter().map(|b| (b.id(), b.rect, b.paint));
        points.chain(bars).collect()
    }

    /// The mark nearest the point on a continuous axis: nearest on x, then
    /// on y among the marks there.
    pub(super) fn continuous_hit(&self, x: f32, y: f32) -> Option<MarkId> {
        let dots = self.surface.dots_x;
        let distance = |r: &Rect| {
            let dx = (r.x - x).max(x - (r.x + r.width)).max(0.0);
            let dy = (r.y - y).max(y - (r.y + r.height)).max(0.0);
            ((dx * dots).round(), dy)
        };
        (self.continuous_drawn().into_iter())
            .min_by(|a, b| {
                let (da, db) = (distance(&a.1), distance(&b.1));
                da.0.total_cmp(&db.0).then(da.1.total_cmp(&db.1))
            })
            .map(|m| m.0)
    }

    /// The datum of mark `mark` among the lines, with its line.
    fn datum(lines: &[Line], mark: MarkId) -> Option<(&Line, &Datum)> {
        let line = lines.iter().find(|l| l.key == mark.series)?;
        Some((line, line.data.iter().find(|d| d.key == mark.key)?))
    }

    /// The tooltip on a continuous axis: the hovered or focused mark's x,
    /// and every series' value there (the nearest on x in a raw series).
    pub(super) fn continuous_tooltip(&self) -> Option<Tooltip> {
        let drawn = self.continuous_drawn();
        let find = |m: Option<MarkId>| drawn.iter().find(|d| Some(d.0) == m);
        let focused = self.mark_focus.map(|f| f.mark);
        let &(mark, rect, _) = find(self.hovered).or_else(|| find(focused))?;
        let lines = self.lines();
        let (_, datum) = Self::datum(&lines, mark)?;
        let rows = (lines.iter())
            .filter_map(|l| {
                let near = match self.raw.is_some() {
                    true => (l.data.iter())
                        .filter(|d| d.y().is_some())
                        .min_by(|a, b| (a.x - datum.x).abs().total_cmp(&(b.x - datum.x).abs()))?,
                    false => l.data.iter().find(|d| d.x.to_bits() == datum.x.to_bits())?,
                };
                Some(TooltipRow {
                    paint: self.paints_of(l.key)?,
                    title: l.title.clone(),
                    value: self.value_text(near.value.as_ref(), l.measure),
                    figures: (near.figures)
                        .map_or_else(Vec::new, |f| self.figure_texts(&f, l.measure)),
                })
            })
            .collect();
        Some(Tooltip {
            mark,
            anchor: (rect.x + rect.width / 2.0, rect.y),
            title: self.x_text(datum),
            rows,
        })
    }

    /// Every series on a continuous axis with its values in view.
    pub(super) fn continuous_summary(&self) -> ChartSummary {
        let lines = self.lines();
        let domain = self.geometry.as_ref().and_then(|g| g.domain);
        let closed = self.closed_domain();
        let series = (lines.iter())
            .map(|l| SummarySeries {
                title: l.title.clone(),
                paint: self.paints_of(l.key),
                values: (l.data.iter())
                    .filter(|d| domain.is_some_and(|(lo, hi)| shows(d, lo, hi, closed)))
                    .map(|d| (self.x_text(d), self.value_text(d.value.as_ref(), l.measure)))
                    .collect(),
            })
            .collect();
        ChartSummary { series }
    }

    /// Space on a continuous axis: a raw mark picks its row, any other
    /// toggles its slice.
    pub(super) fn pick_mark(&mut self) {
        let Some(focus) = self.mark_focus else { return };
        if self.raw.is_some() {
            let key = focus.mark.key;
            match self.picks.iter().position(|&k| k == key) {
                Some(i) => {
                    self.picks.remove(i);
                }
                None => self.picks.push(key),
            }
            self.effects
                .push_back(ChartEffect::PicksChanged(self.picks.clone()));
            return;
        }
        let mark = focus.mark;
        match self.slices.iter().position(|&m| m == mark) {
            Some(i) => {
                self.slices.remove(i);
            }
            None => self.slices.push(mark),
        }
        self.effects
            .push_back(ChartEffect::SlicesChanged(self.slices.clone()));
    }

    /// `x` on a continuous axis: a raw mark's row menu.
    pub(super) fn mark_row_menu(&mut self) {
        if let (Some(focus), Some(_)) = (self.mark_focus, &self.raw) {
            self.effects.push_back(ChartEffect::RowMenuRequested {
                row: focus.mark.key,
            });
        }
    }

    /// Enter on a bucket or bin: `Activated` with the rows it aggregates,
    /// the filters in force, its span along x and its series.
    pub(super) fn activate_mark(&mut self) {
        let Some(focus) = self.mark_focus else { return };
        if self.raw.is_some() {
            return;
        }
        let lines = self.lines();
        let Some((line, datum)) = Self::datum(&lines, focus.mark) else {
            return;
        };
        let mut conditions = (self.requested.as_ref())
            .map(|s| s.rows.filter.conditions.conditions().to_vec())
            .unwrap_or_default();
        // A time series's range Condition is the chart's own read, not a
        // filter the user set.
        let range = self.range_condition();
        conditions.retain(|c| !range.contains(c));
        if let Some(field) = self.applied.category() {
            let scalar = |v: f64| match self.applied {
                ChartSpec::Histogram(_) => Scalar::Number(v),
                _ => Scalar::Date(v.round() as i64),
            };
            conditions.push(Condition::compare(
                field,
                Comparison::AtLeast(scalar(datum.x)),
            ));
            conditions.push(Condition::compare(
                field,
                Comparison::Less(scalar(datum.end)),
            ));
        }
        if let (Some(series), Some(label)) = (self.applied.series(), &line.label) {
            conditions.push(Condition::one_of(series, vec![self.listed(label)]));
        }
        self.effects.push_back(ChartEffect::Activated {
            mark: focus.mark,
            drill_down: DrillDown::new(conditions),
        });
    }

    /// `+` (or `=`, unshifted on most keyboards), `-` and `0` on a time
    /// series: zoom in or out about the middle (or the focused mark), or
    /// return live.
    pub(super) fn time_key(&mut self, text: &str) -> bool {
        if !matches!(self.applied, ChartSpec::TimeSeries(_)) {
            return false;
        }
        let Some(g) = self.geometry.clone() else {
            return false;
        };
        let middle = match self.mark_focus {
            Some(f) => Self::x_at(&g, f.x),
            None => g.plot.x + g.plot.width / 2.0,
        };
        match text {
            "+" | "=" => self.zoom(middle, 0.5),
            "-" => self.zoom(middle, 2.0),
            "0" => self.live(),
            _ => return false,
        }
        true
    }
}
