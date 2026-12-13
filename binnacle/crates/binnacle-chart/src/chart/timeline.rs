//! The state timeline: an entity a band down the plot, its runs of states
//! along a time axis. The band axis is the current-state table's rows,
//! read through a Window as the Grid reads them, so it scrolls over any
//! number of entities. Each row read records its state ([`Runs::observe`]),
//! a deleted row ends its last run, and a history source (`<kind>.log`, a
//! row per change) read once on open gives the runs before it.
//!
//! Level of detail is per entity row: its runs while they are at most one
//! a logical column, else each device column's last state, a column the
//! state changed in mixed, switching at the time series' thresholds.

use std::collections::HashMap;
use std::ops::Range;

use binnacle_core::{
    Axis, ChangeNotice, Comparison, Condition, ConditionTree, FilterSpec, Key, Position, Rect,
    Scalar, SortColumn, SortSpec, ViewSpec,
};
use binnacle_format::palette::Level;
use binnacle_format::{FormatOptions, Role, Timestamp, Value, format_stable};

use super::detail::{TO_BUCKETS, TO_ROWS};
use super::runs::{Run, Runs};
use super::{Chart, ChartEffect, Geometry, Marks, window_row};
use crate::infer::ChartSchema;
use crate::scale::Scale;
use crate::snapshot::{
    ChartSummary, MarkFlags, MarkId, Paint, RunMark, SummarySeries, TextPlacement, Tooltip,
    TooltipRow,
};
use crate::spec::{ChartSpec, StateTimelineSpec};
use crate::text::TextStyle;

/// The most history rows a timeline reads: a log table's snapshot holds at
/// most this many.
pub const HISTORY_ROWS: u64 = 10_000;

/// A state timeline's history source, as the host hands it in: a table of
/// state changes (flotilla's `<kind>.log`), a row per change of an entity
/// (`entity`, holding the value the timeline's `row` field holds) to the
/// state `to` at the time `at`, from the state `from` where it says.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub entity: Key,
    pub to: Key,
    pub at: Key,
    pub from: Option<Key>,
}

impl History {
    pub fn new(entity: Key, to: Key, at: Key) -> Self {
        History {
            entity,
            to,
            at,
            from: None,
        }
    }

    pub fn from(mut self, from: Key) -> Self {
        self.from = Some(from);
        self
    }

    /// A log table's history by its roles: `transition-to` and, where it
    /// has one, `transition-from`; the `time` field for `at`; and for the
    /// entity the first key field that is neither. `None` without them.
    pub fn from_schema(schema: &ChartSchema) -> Option<History> {
        let with = |role: Role| (schema.fields.iter()).find(|f| f.roles.contains(&role));
        let to = with(Role::TransitionTo)?.key;
        let at = with(Role::Time)?.key;
        let from = with(Role::TransitionFrom).map(|f| f.key);
        let entity = *(schema.primary_key.iter()).find(|&&k| k != at && Some(k) != Some(to))?;
        Some(History {
            entity,
            to,
            at,
            from,
        })
    }

    /// The fields read from each history row, in order: the entity, `to`,
    /// `at`, then `from` where there is one.
    fn fields(&self) -> Vec<Key> {
        let mut fields = vec![self.entity, self.to, self.at];
        fields.extend(self.from);
        fields
    }
}

/// Reading the history source: asked for once on open, read whole, and
/// then kept only as the runs it gave.
#[derive(Clone, Debug)]
pub(super) struct HistoryRead {
    source: History,
    fields: Vec<Key>,
    asked: bool,
    count: Option<u64>,
    values: Vec<Option<Value>>,
    done: bool,
    /// The start of the window asked for: what a first change was in
    /// before is drawn from here. With no window, from the earliest
    /// change read.
    floor: Option<i64>,
}

impl HistoryRead {
    /// The same source, to be read again for a new spec.
    pub(super) fn restarted(self) -> HistoryRead {
        HistoryRead {
            asked: false,
            count: None,
            values: Vec::new(),
            done: false,
            ..self
        }
    }
}

/// What a state timeline keeps between frames.
#[derive(Clone, Debug, Default)]
pub(super) struct Timeline {
    pub runs: Runs,
    pub history: Option<HistoryRead>,
    /// The entities drawn as columns of last states, by their identity.
    pub bucketed: HashMap<String, bool>,
    /// The states without a declared category, in the order first seen:
    /// each keeps its paint.
    pub states: Vec<String>,
    pub drawn: Vec<RunMark>,
}

/// The entity a row's `row` value names: none for a null, which no runs
/// are kept for, so null rows never share one entity's runs.
pub(super) fn entity_of(value: &Value) -> Option<String> {
    (!matches!(value, Value::Null)).then(|| identity(value))
}

/// An entity's identity, or a state's: its text, or its value written
/// plainly.
pub(super) fn identity(value: &Value) -> String {
    match value {
        Value::Text(t) => t.clone(),
        Value::Null => String::new(),
        v => {
            let zone = binnacle_format::FixedOffset(0);
            let ctx = binnacle_format::FormatContext::new(Timestamp::UNIX_EPOCH, &zone);
            format_stable(v, None, Role::None, &FormatOptions::default(), &ctx).text
        }
    }
}

/// One mark before its rect: a run, or a stretch of device columns.
struct Stretch {
    first: usize,
    last: usize,
    start: i64,
    end: Option<i64>,
    state: Option<Value>,
    changes: u32,
}

impl Chart {
    fn timeline_spec(&self) -> Option<&StateTimelineSpec> {
        match &self.applied {
            ChartSpec::StateTimeline(st) => Some(st),
            _ => None,
        }
    }

    /// Hands in the timeline's history source, or none: it is read once,
    /// on open, for the window shown then ([`ChartEffect::HistoryRequested`]);
    /// after that the chart records changes itself.
    pub fn set_history(&mut self, history: Option<History>) {
        self.timeline.history = history.map(|source| HistoryRead {
            fields: source.fields(),
            source,
            asked: false,
            count: None,
            values: Vec::new(),
            done: false,
            floor: None,
        });
    }

    /// The fields each history row's values are read from, in order: the
    /// columns of [`Chart::set_history_values`].
    pub fn history_fields(&self) -> Option<&[Key]> {
        self.timeline.history.as_ref().map(|h| h.fields.as_slice())
    }

    /// A Change Notice from the history source. Its count is all that
    /// matters: the rows are read again, whole, up to [`HISTORY_ROWS`].
    pub fn history_notice(&mut self, notice: ChangeNotice) {
        let Some(h) = self.timeline.history.as_mut() else {
            return;
        };
        // The log is a snapshot, read once on open: its runs are built, and
        // recording carries on from the main source. A later change to it
        // would only replay what is held.
        if h.done {
            return;
        }
        let count = h.count.unwrap_or(0);
        let count = match notice {
            ChangeNotice::Reset(n) | ChangeNotice::Refiltered(n) => n,
            ChangeNotice::Inserted { n, .. } => count.saturating_add(n),
            ChangeNotice::Removed { at, n } => count - n.min(count.saturating_sub(at)),
            ChangeNotice::Reordered | ChangeNotice::ContentChanged(_) => count,
            _ => return,
        };
        h.count = Some(count.min(HISTORY_ROWS));
        h.values.clear();
        h.done = false;
    }

    /// The values of history rows from Position `start`, row by row, each
    /// [`Chart::history_fields`] wide. Once every row asked for has come,
    /// they become runs.
    pub fn set_history_values(&mut self, start: Position, values: &[Value]) {
        let Some(h) = self.timeline.history.as_mut() else {
            return;
        };
        let (Some(count), width) = (h.count, h.fields.len()) else {
            return;
        };
        if h.done {
            return;
        }
        let cells = count as usize * width;
        if h.values.len() != cells {
            h.values = vec![None; cells];
        }
        let first = start as usize * width;
        for (i, v) in values.iter().enumerate() {
            if let Some(slot) = h.values.get_mut(first + i) {
                *slot = Some(v.clone());
            }
        }
        if !h.values.iter().all(Option::is_some) {
            return;
        }
        h.done = true;
        let rows: Vec<Vec<Value>> = (std::mem::take(&mut h.values).chunks(width))
            .map(|c| c.iter().flatten().cloned().collect())
            .collect();
        let (floor, from) = (h.floor, h.source.from.is_some());
        let mut changes: Vec<(String, Option<Value>, Value, i64)> = (rows.into_iter())
            .filter_map(|row| {
                let at = self.time_of(&row[2])? as i64;
                let from = from.then(|| row[3].clone());
                Some((entity_of(&row[0])?, from, row[1].clone(), at))
            })
            .collect();
        changes.sort_by_key(|c| c.3);
        let earliest = changes.first().map_or(i64::MAX, |c| c.3);
        let floor = floor.unwrap_or(earliest);
        for (entity, from, to, at) in changes {
            self.timeline.runs.transition(&entity, from, to, at, floor);
        }
        // The rows read since open are newer than the log.
        self.record();
    }

    /// The history source's rows the host must fill this frame.
    pub(super) fn history_request(&self) -> Option<Range<Position>> {
        let h = self.timeline.history.as_ref()?;
        (h.asked && !h.done)
            .then_some(0..h.count?)
            .filter(|r| !r.is_empty())
    }

    /// Asks once for the history of the window shown: its rows of changes
    /// in the window, in order of time.
    pub(super) fn ask_history(&mut self) {
        if !self.unavailable.is_empty() || !self.unbound.is_empty() {
            return;
        }
        let window = self.time.window.map(|w| self.plain_window_range(&w));
        let Some(h) = self.timeline.history.as_mut() else {
            return;
        };
        if h.asked {
            return;
        }
        h.asked = true;
        h.floor = None;
        let at = h.source.at;
        let sort = SortSpec::new(vec![SortColumn::ascending(at)]);
        let mut spec = ViewSpec::default().with_sort(Axis::Rows, sort);
        if let Some((from, to)) = window {
            let (from, to) = (from.floor() as i64, to.ceil() as i64);
            h.floor = Some(from);
            let between = Comparison::Between(Scalar::Date(from), Scalar::Date(to));
            let conditions = ConditionTree::from(vec![Condition::compare(at, between)]);
            spec.rows.filter = FilterSpec::default().with_conditions(conditions);
        }
        let effect = ChartEffect::HistoryRequested(Box::new(spec));
        self.effects.push_back(effect);
    }

    /// Records what each row of the Window says now: its state, its
    /// current run's start and its end.
    pub(super) fn record(&mut self) {
        let Some(st) = self.timeline_spec() else {
            return;
        };
        let (time, end) = (st.time.is_some(), st.end.is_some());
        let width = self.width();
        let now = self.now.unix_millis();
        if width == 0 {
            return;
        }
        let seen: Vec<(String, Value, Option<i64>, Option<i64>)> = (self.values.chunks(width))
            .filter(|row| row.iter().all(Option::is_some))
            .filter_map(|row| {
                let cell = |i: usize| row[i].as_ref().expect("all held");
                let ms = |i: usize| self.time_of(cell(i)).map(|t| t as i64);
                let start = time.then(|| ms(2)).flatten();
                let ends = end.then(|| ms(2 + usize::from(time))).flatten();
                Some((entity_of(cell(0))?, cell(1).clone(), start, ends))
            })
            .collect();
        for (entity, state, start, end) in seen {
            self.timeline.runs.observe(&entity, state, start, end, now);
        }
    }

    /// The Window's rows `at..at + n` were deleted: each one's last run
    /// ends now.
    pub(super) fn record_removed(&mut self, at: Position, n: u64) {
        let m = self.bands.measure();
        let (window, width) = (m.window_start(), self.width());
        let now = self.now.unix_millis();
        for p in at..at.saturating_add(n) {
            let Some(row) = window_row(p, window) else {
                continue;
            };
            if let Some(Some(v)) = self.values.get(row * width)
                && let Some(entity) = entity_of(v)
            {
                self.timeline.runs.removed(&entity, now);
            }
        }
    }

    /// The time shown: the window, else from the earliest run held to now.
    fn timeline_domain(&self) -> (f64, f64) {
        let now = self.now.unix_millis() as f64;
        let (from, to) = match self.time.window {
            Some(w) => self.plain_window_range(&w),
            None => {
                let earliest = self.timeline.runs.earliest().map(|e| e as f64);
                (earliest.unwrap_or(now - 3_600_000.0), now)
            }
        };
        if to > from {
            (from, to)
        } else {
            (to - 1000.0, to)
        }
    }

    /// The labels down the left, the time ticks under the plot, a line an
    /// entity, and a column for the scrollbar past the plot's height.
    pub(super) fn lay_out_timeline(&mut self) -> Option<Geometry> {
        let s = self.surface;
        let (lh, cw) = (self.measurer.line_height(), self.measurer.char_width());
        let (gx, gy) = match self.measurer.cells() {
            true => (1.0, 1.0),
            false => (s.dots_x, s.dots_y),
        };
        let height = ((s.height - lh) * gy).floor() / gy;
        let count = self.bands.measure().count() as f32;
        let scrolls = count * lh > height;
        let width = (s.width * gx).floor() / gx - if scrolls { cw } else { 0.0 };
        let labels: Vec<String> = (0..self.labels.len()).map(|r| self.band_label(r)).collect();
        let widest = (labels.iter())
            .map(|l| self.measurer.width(l, TextStyle::Label))
            .fold(0.0, f32::max);
        let left = ((widest + cw).min(width * 0.4) * gx).ceil() / gx;
        if height <= 0.0 || width <= left {
            return None;
        }
        let plot = Rect {
            x: left,
            y: 0.0,
            width: width - left,
            height,
        };
        self.bands.set_extent(height);
        self.bands.set_default_size(lh);
        self.bands.clamp_anchor();
        let domain = self.timeline_domain();
        if self.time.window.is_some() {
            self.timeline.runs.prune(domain.0 as i64);
        }
        let x_ticks = self.x_ticks(domain, plot.width);
        Some(Geometry {
            plot,
            scale: Scale::new(std::iter::empty(), 1),
            ticks: Vec::new(),
            legend: false,
            vertical: true,
            scrollbar: scrolls.then_some(Rect {
                x: width,
                y: 0.0,
                width: cw,
                height,
            }),
            domain: Some(domain),
            x_ticks,
            right: None,
        })
    }

    /// A state's paint: its category's level where it declares one, else
    /// its category's index, past the declared ones in the order first
    /// seen.
    fn state_paint(&mut self, state: &Value) -> Paint {
        let text = identity(state);
        let key = self.timeline_spec().map(|st| st.state);
        let facts = key.and_then(|k| self.fields.get(&k)).map(|f| &f.facts);
        if let Some(level) = facts.and_then(|f| f.category_level(&text)) {
            return Paint::Level(level);
        }
        let declared = facts.map_or(0, |f| f.categories.len());
        if let Some(i) = facts.and_then(|f| f.categories.iter().position(|c| c.value == text)) {
            return Paint::Category(i as u32);
        }
        let seen = &mut self.timeline.states;
        let i = match seen.iter().position(|s| *s == text) {
            Some(i) => i,
            None => {
                seen.push(text);
                seen.len() - 1
            }
        };
        Paint::Category((declared + i) as u32)
    }

    /// The state as the state field writes it.
    fn state_text(&self, state: &Value) -> String {
        let key = self.timeline_spec().map(|st| st.state);
        self.stable(state, key)
    }

    /// The marks of one entity's runs across `columns` device columns of
    /// the plot from `from` to `to`: its runs, or past one a logical
    /// column, stretches of columns of one last state, each column the
    /// state changed in mixed.
    fn stretches(&mut self, entity: &str, (from, to): (f64, f64), columns: usize) -> Vec<Stretch> {
        let now = self.now.unix_millis();
        let runs: Vec<Run> = (self.timeline.runs.of(entity).iter())
            .filter(|r| (r.start as f64) < to && r.end.unwrap_or(now) as f64 > from)
            .cloned()
            .collect();
        let logical = self.logical_columns().max(1.0);
        let density = runs.len() as f64 / logical;
        let was = self.timeline.bucketed.get(entity).copied().unwrap_or(false);
        let bucketed = if was {
            density > TO_ROWS
        } else {
            density > TO_BUCKETS
        };
        self.timeline.bucketed.insert(entity.to_owned(), bucketed);
        let per = (to - from) / columns.max(1) as f64;
        let column = |t: f64| ((t - from) / per).floor().clamp(0.0, columns as f64 - 1.0) as usize;
        let span = |r: &Run| {
            let end = r.end.unwrap_or(now) as f64;
            (
                column(r.start as f64),
                column((end - per * 1e-9).max(r.start as f64)),
            )
        };
        if !bucketed {
            // Each edge at the column edge nearest it, so neighbours never
            // share a column; a run narrower than one still gets one, which
            // the runs before give up: the later run, nearer now, is shown.
            let edge = |t: f64| ((t - from) / per).round().clamp(0.0, columns as f64) as usize;
            let mut out: Vec<Stretch> = Vec::with_capacity(runs.len());
            for r in runs {
                let first = edge(r.start as f64).min(columns.saturating_sub(1));
                let last = edge(r.end.unwrap_or(now) as f64).max(first + 1) - 1;
                while let Some(before) = out.last_mut()
                    && before.last >= first
                {
                    match before.first < first {
                        true => before.last = first - 1,
                        false => {
                            out.pop();
                        }
                    }
                }
                out.push(Stretch {
                    first,
                    last,
                    start: r.start,
                    end: r.end,
                    state: Some(r.state),
                    changes: 0,
                });
            }
            return out;
        }
        // Each column's runs and its last one.
        let mut overlaps = vec![0u32; columns];
        let mut last: Vec<Option<usize>> = vec![None; columns];
        for (i, r) in runs.iter().enumerate() {
            let (first, end) = span(r);
            for c in first..=end {
                overlaps[c] += 1;
                last[c] = Some(i);
            }
        }
        let mut out: Vec<Stretch> = Vec::new();
        for c in 0..columns {
            let Some(i) = last[c] else { continue };
            let mixed = overlaps[c] > 1;
            let state = (!mixed).then(|| runs[i].state.clone());
            let extends = out.last().is_some_and(|s: &Stretch| {
                s.last + 1 == c && (s.changes > 0) == mixed && s.state == state
            });
            let at = |c: usize| (from + per * c as f64) as i64;
            match out.last_mut() {
                Some(s) if extends => {
                    s.last = c;
                    s.changes += overlaps[c] - 1;
                    if mixed {
                        s.end = Some(at(c + 1));
                    }
                }
                _ => out.push(Stretch {
                    first: c,
                    last: c,
                    start: if mixed { at(c) } else { runs[i].start },
                    end: if mixed { Some(at(c + 1)) } else { runs[i].end },
                    state,
                    changes: overlaps[c] - 1,
                }),
            }
        }
        out
    }

    /// Each entity's label down the left and its runs along its band, the
    /// time ticks under the plot.
    pub(super) fn timeline_marks(&mut self, g: &Geometry, marks: &mut Marks) {
        let (lh, cw) = (self.measurer.line_height(), self.measurer.char_width());
        let p = g.plot;
        let domain = g.domain.unwrap_or((0.0, 1.0));
        let columns = self.device_columns() as usize;
        let dots_x = self.surface.dots_x;
        let left = |c: usize| p.x + c as f32 / dots_x;
        let window = self.bands.measure().window_start();
        let strip = self.bands.strip().to_vec();
        let width = self.width();
        let mut runs = Vec::new();
        let mut shown = std::collections::HashSet::new();
        for item in strip.iter().filter(|i| i.key.is_some()) {
            let Some(row) = window_row(item.position, window) else {
                continue;
            };
            // A band only partly in view is left out, as a gauge's line
            // is, until it scrolls wholly in.
            let y = p.y + item.offset;
            if item.offset < -1e-3 || y + item.size > p.y + p.height + 1e-3 {
                continue;
            }
            let label = self.band_label(row);
            let label_width = self.measurer.width(&label, TextStyle::Label);
            marks.texts.push(TextPlacement {
                text: label,
                x: 0.0,
                y,
                width: label_width.min(p.x),
                style: TextStyle::Label,
            });
            let Some(Some(entity)) = self.values.get(row * width) else {
                continue;
            };
            let Some(entity) = entity_of(entity) else {
                continue;
            };
            shown.insert(entity.clone());
            for s in self.stretches(&entity, domain, columns) {
                let paint = match &s.state {
                    Some(state) => self.state_paint(state),
                    None => Paint::Level(Level::Neutral),
                };
                let rect = Rect {
                    x: left(s.first),
                    y,
                    width: (s.last + 1 - s.first) as f32 / dots_x,
                    height: item.size.min(lh),
                };
                let mark = RunMark {
                    rect,
                    key: item.key.expect("filtered"),
                    start: Timestamp::from_unix_millis(s.start),
                    end: s.end.map(Timestamp::from_unix_millis),
                    paint,
                    changes: s.changes,
                    flags: MarkFlags::default(),
                };
                let flags = self.flags(mark.id(), false, None);
                runs.push(RunMark { flags, ..mark });
                // The state on its run where it fits, and a critical one's
                // glyph where only that does.
                if let Some(state) = &s.state {
                    let text = self.state_text(state);
                    let w = self.measurer.width(&text, TextStyle::Mark);
                    let glyph = (paint == Paint::Level(Level::Critical) && rect.width >= cw)
                        .then(|| "!".to_owned());
                    let (text, w) = match (w + cw <= rect.width, glyph) {
                        (true, _) => (text, w),
                        (false, Some(g)) => {
                            let w = self.measurer.width(&g, TextStyle::Mark);
                            (g, w)
                        }
                        (false, None) => continue,
                    };
                    marks.texts.push(TextPlacement {
                        text,
                        x: rect.x,
                        y,
                        width: w,
                        style: TextStyle::Mark,
                    });
                }
            }
        }
        self.timeline.bucketed.retain(|e, _| shown.contains(e));
        let (lo, hi) = domain;
        for (x, text, width) in g.x_ticks.iter().cloned() {
            let share = ((x - lo) / (hi - lo)) as f32;
            let x = p.x + super::series::tick_left(share, width, p.width);
            marks.texts.push(TextPlacement {
                text,
                x,
                y: p.y + p.height,
                width,
                style: TextStyle::Tick,
            });
        }
        marks.runs = runs;
    }

    /// The hovered run's tooltip: its entity, its state (a mixed bucket's
    /// changes and last state) and when it ran.
    pub(super) fn timeline_tooltip(&self) -> Option<Tooltip> {
        let mark = self.hovered?;
        let run = self.timeline.drawn.iter().find(|r| r.id() == mark)?;
        let m = self.bands.measure();
        let row = window_row(m.position_of(run.key)?, m.window_start())?;
        let state_title = (self.timeline_spec())
            .and_then(|st| self.fields.get(&st.state))
            .map_or_else(|| "State".to_owned(), |f| f.title.clone());
        let at = |t: Timestamp| self.stable(&Value::DateTime(t), None);
        let value = match run.mixed() {
            true => format!("mixed, {} changes", run.changes),
            false => self.run_state_text(run).unwrap_or_default(),
        };
        let mut rows = vec![TooltipRow {
            paint: run.paint,
            title: state_title,
            value,
            figures: Vec::new(),
        }];
        rows.push(TooltipRow {
            paint: run.paint,
            title: "From".to_owned(),
            value: at(run.start),
            figures: Vec::new(),
        });
        rows.push(TooltipRow {
            paint: run.paint,
            title: "To".to_owned(),
            value: run.end.map_or_else(|| "now".to_owned(), at),
            figures: Vec::new(),
        });
        Some(Tooltip {
            mark,
            anchor: (run.rect.x + run.rect.width / 2.0, run.rect.y),
            title: self.band_label(row),
            rows,
        })
    }

    /// A drawn run's state as Stable Text, from the runs held.
    fn run_state_text(&self, run: &RunMark) -> Option<String> {
        let m = self.bands.measure();
        let row = window_row(m.position_of(run.key)?, m.window_start())?;
        let entity = entity_of(self.values.get(row * self.width())?.as_ref()?)?;
        let start = run.start.unix_millis();
        let held = (self.timeline.runs.of(&entity).iter()).find(|r| r.start == start)?;
        Some(self.state_text(&held.state))
    }

    /// The accessible summary: each entity in the Window and its state now.
    pub(super) fn timeline_summary(&self) -> ChartSummary {
        let Some(st) = self.timeline_spec() else {
            return ChartSummary::default();
        };
        let title =
            (self.fields.get(&st.state)).map_or_else(|| "State".to_owned(), |f| f.title.clone());
        let width = self.width();
        let values = (self.values.chunks(width.max(1)).enumerate())
            .filter_map(|(r, row)| {
                let state = row.get(1)?.as_ref()?;
                Some((self.band_label(r), self.state_text(state)))
            })
            .collect();
        ChartSummary {
            series: vec![SummarySeries {
                title,
                paint: None,
                values,
            }],
        }
    }

    /// The runs drawn, as hit testing sees them.
    pub(super) fn timeline_drawn(&self) -> Vec<(MarkId, Rect, Paint)> {
        (self.timeline.drawn.iter())
            .map(|r| (r.id(), r.rect, r.paint))
            .collect()
    }

    /// A scroll of the entity rows: by a distance, by whole rows, or to a
    /// share of the way; on a terminal, to the nearest whole row.
    pub(super) fn timeline_scroll(&mut self, action: &binnacle_core::Action) {
        use binnacle_core::Action;
        match *action {
            Action::Scroll { dy, .. } => {
                self.bands.scroll(dy);
            }
            Action::ScrollBy {
                axis: Axis::Rows,
                items,
            } => {
                self.bands.scroll_items(items);
            }
            Action::ScrollTo {
                axis: Axis::Rows,
                fraction,
            } => {
                self.bands.scroll_to(fraction);
            }
            _ => return,
        }
        // A terminal draws whole lines: the rows land on the nearest one.
        let anchor = self.bands.anchor();
        if self.measurer.cells() && anchor.offset.abs() > 1e-3 {
            let past = anchor.offset > self.measurer.line_height() / 2.0;
            self.bands.scroll_to_item(anchor.position + u64::from(past));
        }
    }
}
