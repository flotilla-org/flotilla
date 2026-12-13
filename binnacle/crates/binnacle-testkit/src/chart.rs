//! Feeding a [`Chart`] from a grouped Table Source, as a host does: the
//! chart's View Spec goes to the source, the source's Change Notices come
//! back, and each frame's Windows are filled with Keys, the group values
//! as labels and the pivot's figures as values. For the scenario harness
//! and demos; behind `fake-tables`.

use std::ops::Range;

use binnacle_chart::{
    ArcMark, BarMark, Chart, ChartDamage, ChartEffect, ChartSnapshot, ChartSummary, LegendEntry,
    LineMark, MarkId, PointMark, RunMark, Shown, Surface, TextPlacement, TextStyle, Tooltip,
};
use binnacle_core::Scalar;
use binnacle_core::{Axis, ChangeNotice, Key, Located, Position, Rect, StripItem, Thumb, ViewSpec};
use binnacle_described::DescribedSource;
use binnacle_format::{Timestamp, Value};
use binnacle_group::{Figure, GroupedMemory, Path};
use binnacle_memory::{PumpSource, Viewed};

/// What the pump asks of a grouped Table Source.
pub trait ChartSource {
    /// Presents the table as `spec` asks.
    fn view(&mut self, spec: &ViewSpec) -> Viewed;
    /// The Keys at `range` on `axis`.
    fn keys(&mut self, axis: Axis, range: Range<Position>) -> Vec<Key>;
    /// The group path of the item `key` on either axis.
    fn path(&self, key: Key) -> Option<Path>;
    /// The figure where the row `row` meets the column `col`.
    fn figure(&self, row: Key, col: Key) -> Option<Figure>;
    /// Where the item `key` on `axis` is now.
    fn locate(&mut self, axis: Axis, key: Key) -> Located;
    /// The table's own live row count, where it keeps one apart from the
    /// rows it holds.
    fn row_count(&self) -> Option<u64> {
        None
    }
    /// The value of base field `field` in the row `row`, for a raw chart.
    fn cell(&mut self, row: Key, field: Key) -> Value;
    /// How many items `axis` has.
    fn count(&self, axis: Axis) -> u64;
}

impl ChartSource for DescribedSource {
    fn view(&mut self, spec: &ViewSpec) -> Viewed {
        PumpSource::view(self, spec)
    }

    fn keys(&mut self, axis: Axis, range: Range<Position>) -> Vec<Key> {
        self.window(axis, range).keys
    }

    fn path(&self, key: Key) -> Option<Path> {
        DescribedSource::path(self, key).cloned()
    }

    fn figure(&self, row: Key, col: Key) -> Option<Figure> {
        self.pivot_cell(row, col)
    }

    fn locate(&mut self, axis: Axis, key: Key) -> Located {
        PumpSource::locate(self, axis, key)
    }

    /// The `Count` the server last sent.
    fn row_count(&self) -> Option<u64> {
        self.status().count.map(|(n, _)| n)
    }

    fn cell(&mut self, row: Key, field: Key) -> Value {
        DescribedSource::cell(self, row, field)
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn count(&self, axis: Axis) -> u64 {
        DescribedSource::count(self, axis)
    }
}

/// A source that logs the ranges read from it, with a row count of its own
/// if `count` gives one.
struct Logged<'s, S> {
    source: &'s mut S,
    reads: Vec<(Axis, Range<Position>)>,
    count: Option<u64>,
}

impl<S: ChartSource> ChartSource for Logged<'_, S> {
    fn view(&mut self, spec: &ViewSpec) -> Viewed {
        self.source.view(spec)
    }

    fn keys(&mut self, axis: Axis, range: Range<Position>) -> Vec<Key> {
        self.reads.push((axis, range.clone()));
        self.source.keys(axis, range)
    }

    fn path(&self, key: Key) -> Option<Path> {
        self.source.path(key)
    }

    fn figure(&self, row: Key, col: Key) -> Option<Figure> {
        self.source.figure(row, col)
    }

    fn locate(&mut self, axis: Axis, key: Key) -> Located {
        self.source.locate(axis, key)
    }

    fn row_count(&self) -> Option<u64> {
        self.count.or_else(|| self.source.row_count())
    }

    fn cell(&mut self, row: Key, field: Key) -> Value {
        self.source.cell(row, field)
    }

    fn count(&self, axis: Axis) -> u64 {
        self.source.count(axis)
    }
}

/// A [`GroupedMemory`] with the host's rows.
pub struct Grouped<'a, R> {
    pub source: &'a mut GroupedMemory<R>,
    pub rows: &'a [R],
}

impl<R> ChartSource for Grouped<'_, R> {
    fn view(&mut self, spec: &ViewSpec) -> Viewed {
        self.source.view(self.rows, spec)
    }

    fn keys(&mut self, axis: Axis, range: Range<Position>) -> Vec<Key> {
        self.source.window(self.rows, axis, range).keys
    }

    fn path(&self, key: Key) -> Option<Path> {
        self.source.path(key).cloned()
    }

    fn figure(&self, row: Key, col: Key) -> Option<Figure> {
        self.source.cell(row, col)
    }

    fn locate(&mut self, axis: Axis, key: Key) -> Located {
        self.source.locate(self.rows, axis, key)
    }

    /// A date column's as a date, a number's as a number, any other's text.
    fn cell(&mut self, row: Key, field: Key) -> Value {
        let source = self.source.source_mut();
        let Some(row) = source
            .logical_index(Axis::Rows, row)
            .and_then(|i| self.rows.get(i))
        else {
            return Value::Null;
        };
        match source.scalar(field, row) {
            Some(Scalar::Date(ms)) => Value::DateTime(Timestamp::from_unix_millis(ms)),
            Some(Scalar::Number(n)) => Value::Number(n),
            None => source
                .text(field, row)
                .map_or(Value::Null, |t| Value::Text(t.into_owned())),
        }
    }

    fn count(&self, axis: Axis) -> u64 {
        self.source.count(axis)
    }
}

/// A [`GroupedMemory`] that owns its rows: a history source a scenario
/// holds beside its own.
pub struct OwnedGrouped<R> {
    pub rows: Vec<R>,
    pub source: GroupedMemory<R>,
}

impl<R> OwnedGrouped<R> {
    fn grouped(&mut self) -> Grouped<'_, R> {
        Grouped {
            source: &mut self.source,
            rows: &self.rows,
        }
    }
}

impl<R> ChartSource for OwnedGrouped<R> {
    fn view(&mut self, spec: &ViewSpec) -> Viewed {
        self.grouped().view(spec)
    }

    fn keys(&mut self, axis: Axis, range: Range<Position>) -> Vec<Key> {
        self.grouped().keys(axis, range)
    }

    fn path(&self, key: Key) -> Option<Path> {
        self.source.path(key).cloned()
    }

    fn figure(&self, row: Key, col: Key) -> Option<Figure> {
        self.source.cell(row, col)
    }

    fn locate(&mut self, axis: Axis, key: Key) -> Located {
        self.grouped().locate(axis, key)
    }

    fn cell(&mut self, row: Key, field: Key) -> Value {
        self.grouped().cell(row, field)
    }

    fn count(&self, axis: Axis) -> u64 {
        self.source.count(axis)
    }
}

/// A figure as the Typed Value a chart plots: a count as a whole number,
/// a blank as nothing.
pub fn figure_value(figure: Option<Figure>) -> Value {
    match figure {
        Some(Figure::Count(n)) => Value::UInt(n),
        Some(Figure::Number(n)) => Value::Number(n),
        Some(Figure::Blank) | None => Value::Null,
    }
}

/// An item's label: the value of the innermost level on its group path, as
/// text; nothing for an item with none.
/// The text of `key`'s group value at `depth` of its path.
fn level(source: &impl ChartSource, key: Key, depth: usize) -> Value {
    match source
        .path(key)
        .and_then(|p| p.get(depth).map(|(_, v)| v.clone()))
    {
        Some(binnacle_core::Value::Text(text)) => Value::Text(text),
        _ => Value::Null,
    }
}

fn label(source: &impl ChartSource, key: Key) -> Value {
    match source
        .path(key)
        .and_then(|p| p.last().map(|(_, v)| v.clone()))
    {
        Some(binnacle_core::Value::Text(text)) => Value::Text(text),
        _ => Value::Null,
    }
}

/// Hands the chart's Effects to `source` and the notices back, answering
/// `MeasureText` with each character one `char_width` wide. Returns every
/// Effect polled, for the host's own to act on.
pub fn settle(
    chart: &mut Chart,
    source: &mut impl ChartSource,
    char_width: f32,
) -> Vec<ChartEffect> {
    settle_with_history(chart, source, None, char_width)
}

/// As [`settle`], a state timeline's history source answering
/// `HistoryRequested` where there is one.
pub fn settle_with_history<'h>(
    chart: &mut Chart,
    source: &mut impl ChartSource,
    mut history: Option<&mut (dyn ChartSource + 'h)>,
    char_width: f32,
) -> Vec<ChartEffect> {
    let mut polled = Vec::new();
    while let Some(effect) = chart.poll_effect() {
        polled.push(effect.clone());
        match effect {
            ChartEffect::ViewRequested(spec) => {
                let notices = source.view(&spec).notices;
                // A view that only sorts answers `Reordered`: the chart
                // learns the count as a host opening it tells it.
                let counted = notices.iter().any(|(axis, n)| {
                    *axis == Axis::Rows
                        && matches!(n, ChangeNotice::Reset(_) | ChangeNotice::Refiltered(_))
                });
                for (axis, notice) in notices {
                    chart.notice(axis, notice);
                }
                if !counted {
                    chart.notice(Axis::Rows, ChangeNotice::Reset(source.count(Axis::Rows)));
                }
            }
            ChartEffect::Locate(key) => {
                let at = source.locate(Axis::Rows, key);
                chart.located(key, at);
            }
            ChartEffect::HistoryRequested(spec) => {
                let Some(history) = history.as_deref_mut() else {
                    continue;
                };
                let notices = history.view(&spec).notices;
                let counted = notices.iter().any(|(axis, n)| {
                    *axis == Axis::Rows
                        && matches!(n, ChangeNotice::Reset(_) | ChangeNotice::Refiltered(_))
                });
                for (axis, notice) in notices {
                    if axis == Axis::Rows {
                        chart.history_notice(notice);
                    }
                }
                if !counted {
                    chart.history_notice(ChangeNotice::Reset(history.count(Axis::Rows)));
                }
            }
            ChartEffect::MeasureText(texts) => {
                let widths: Vec<(String, TextStyle, f32)> = (texts.into_iter())
                    .map(|(t, s)| {
                        let w = t.chars().count() as f32 * char_width;
                        (t, s, w)
                    })
                    .collect();
                chart.measured(&widths);
            }
            _ => {}
        }
    }
    polled
}

/// Runs one frame on `surface`: settles the Effects, fills the Windows the
/// chart asks for and the values where they meet, and takes the Snapshot.
pub fn frame<'c>(
    chart: &'c mut Chart,
    source: &mut impl ChartSource,
    surface: Surface,
) -> ChartSnapshot<'c> {
    frame_logged(chart, source, surface, &mut Vec::new())
}

/// As [`frame`], adding every Effect polled to `log`.
pub fn frame_logged<'c>(
    chart: &'c mut Chart,
    source: &mut impl ChartSource,
    surface: Surface,
    log: &mut Vec<ChartEffect>,
) -> ChartSnapshot<'c> {
    frame_with_history(chart, source, None, surface, log)
}

/// As [`frame_logged`], with a state timeline's history source, whose rows
/// the frame fills where the chart asks for them.
pub fn frame_with_history<'c, 'h>(
    chart: &'c mut Chart,
    source: &mut impl ChartSource,
    mut history: Option<&mut (dyn ChartSource + 'h)>,
    surface: Surface,
    log: &mut Vec<ChartEffect>,
) -> ChartSnapshot<'c> {
    log.extend(settle_with_history(
        chart,
        source,
        history.as_deref_mut(),
        1.0,
    ));
    // The source's own count, or none since it went: the chart follows.
    chart.set_source_count(source.row_count());
    let requests = chart.begin_frame(surface);
    if let (Some(range), Some(history), Some(fields)) = (
        requests.history.clone(),
        history.as_deref_mut(),
        chart.history_fields().map(<[Key]>::to_vec),
    ) {
        let keys = history.keys(Axis::Rows, range.clone());
        let values: Vec<Value> = (keys.iter())
            .flat_map(|&r| fields.iter().map(move |&f| (r, f)))
            .map(|(r, f)| history.cell(r, f))
            .collect();
        chart.set_history_values(range.start, &values);
    }
    for (axis, range) in [(Axis::Cols, requests.cols), (Axis::Rows, requests.rows)] {
        let Some(range) = range else { continue };
        let keys = source.keys(axis, range.clone());
        chart.set_window(axis, range.start, &keys);
        // With a colour source, a column's path ends with its series and
        // then its colour.
        let colors = chart.color_level().filter(|_| axis == Axis::Cols);
        let labels: Vec<Value> = match colors {
            Some(at) => keys.iter().map(|&k| level(source, k, at - 1)).collect(),
            None => keys.iter().map(|&k| label(source, k)).collect(),
        };
        chart.set_labels(axis, range.start, &labels);
        if let Some(at) = colors {
            let values: Vec<Value> = keys.iter().map(|&k| level(source, k, at)).collect();
            chart.set_colors(range.start, &values);
        }
    }
    if let (Some((rows, _)), Some(fields)) = (chart.missing_values(), chart.raw_fields()) {
        let fields = fields.to_vec();
        let row_keys = source.keys(Axis::Rows, rows.clone());
        let values: Vec<Value> = (row_keys.iter())
            .flat_map(|&r| fields.iter().map(move |&f| (r, f)))
            .map(|(r, f)| source.cell(r, f))
            .collect();
        chart.set_values(rows.start, 0, fields.len(), &values);
    } else if let Some((rows, cols)) = chart.missing_values() {
        let row_keys = source.keys(Axis::Rows, rows.clone());
        let col_keys = source.keys(Axis::Cols, cols.clone());
        let values: Vec<Value> = (row_keys.iter())
            .flat_map(|&r| col_keys.iter().map(move |&c| (r, c)))
            .map(|(r, c)| figure_value(source.figure(r, c)))
            .collect();
        chart.set_values(rows.start, cols.start, col_keys.len(), &values);
    }
    // The Windows may have asked where the focused band went.
    log.extend(settle_with_history(chart, source, history, 1.0));
    chart.snapshot()
}

/// One frame's Snapshot, owned, with each bar's labels.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartFrame {
    pub generation: binnacle_core::Generation,
    pub damage: ChartDamage,
    pub plot: Rect,
    pub bars: Vec<BarMark>,
    pub runs: Vec<RunMark>,
    pub points: Vec<PointMark>,
    pub lines: Vec<LineMark>,
    pub shown: Option<Shown>,
    pub texts: Vec<TextPlacement>,
    pub legend: Vec<LegendEntry>,
    /// The colours `Paint::Declared` indexes.
    pub colors: Vec<binnacle_format::palette::Color>,
    pub tooltip: Option<Tooltip>,
    pub summary: ChartSummary,
    pub unbound: Vec<String>,
    pub unavailable: Vec<binnacle_chart::Missing>,
    pub not_applied: Vec<binnacle_chart::Missing>,
    pub arcs: Vec<ArcMark>,
    pub tracks: Vec<Rect>,
    pub bands: Vec<StripItem>,
    pub thumb: Thumb,
    pub scrollbar: Option<Rect>,
    pub vertical: bool,
    /// Each bar's band label and series label (empty without one), parallel
    /// to `bars`.
    pub labels: Vec<(String, String)>,
    /// The ranges of Keys the frame read from the source, by axis.
    pub reads: Vec<(Axis, Range<Position>)>,
}

impl ChartFrame {
    /// The bar whose band and series are labelled so.
    pub fn bar(&self, band: &str, series: &str) -> Option<&BarMark> {
        (self.labels.iter())
            .position(|(b, s)| b == band && s == series)
            .map(|i| &self.bars[i])
    }

    /// The band and series labels of the mark `mark`, if drawn.
    pub fn labels_of(&self, mark: MarkId) -> Option<(&str, &str)> {
        let i = self.bars.iter().position(|b| b.id() == mark)?;
        Some((self.labels[i].0.as_str(), self.labels[i].1.as_str()))
    }

    /// The labels of the bars drawn with `flag` set.
    pub fn flagged(&self, flag: impl Fn(&BarMark) -> bool) -> Vec<(String, String)> {
        (self.bars.iter().zip(&self.labels))
            .filter(|(b, _)| flag(b))
            .map(|(_, l)| l.clone())
            .collect()
    }

    /// The points of the line for series `series`, in order.
    pub fn line(&self, series: Key) -> &[PointMark] {
        (self.lines.iter())
            .find(|l| l.series == series)
            .map_or(&[], |l| &self.points[l.start..l.end])
    }

    /// The texts in `style`, in order.
    pub fn texts(&self, style: TextStyle) -> Vec<&str> {
        (self.texts.iter())
            .filter(|t| t.style == style)
            .map(|t| t.text.as_str())
            .collect()
    }
}

/// A Chart over a [`GroupedMemory`] driven through the frame loop, its rows
/// changing as a live feed changes them.
pub struct ChartScenario<R> {
    pub rows: Vec<R>,
    pub source: GroupedMemory<R>,
    pub chart: Chart,
    pub surface: Surface,
    /// The width a character measures when the chart asks.
    pub char_width: f32,
    /// Every Effect the chart emitted, in order.
    pub effects: Vec<ChartEffect>,
    /// Every range of Keys read from the source, by axis, in order.
    pub reads: Vec<(Axis, Range<Position>)>,
    /// A row count the source keeps apart from its rows, as a Described
    /// Table's `Count`; `None` for none, or one that went.
    pub source_count: Option<u64>,
    /// A state timeline's history source, answering `HistoryRequested`.
    pub history: Option<Box<dyn ChartSource>>,
}

impl<R> ChartScenario<R> {
    pub fn new(rows: Vec<R>, source: GroupedMemory<R>, chart: Chart, surface: Surface) -> Self {
        ChartScenario {
            rows,
            source,
            chart,
            surface,
            char_width: 1.0,
            effects: Vec::new(),
            reads: Vec::new(),
            source_count: None,
            history: None,
        }
    }

    /// Hands over the chart's Effects, as a host does between frames.
    pub fn settle(&mut self) {
        let mut source = Grouped {
            source: &mut self.source,
            rows: &self.rows,
        };
        let history = self
            .history
            .as_deref_mut()
            .map(|h| h as &mut dyn ChartSource);
        let polled = settle_with_history(&mut self.chart, &mut source, history, self.char_width);
        self.effects.extend(polled);
    }

    /// Runs one frame and returns its Snapshot.
    pub fn frame(&mut self) -> ChartFrame {
        let mut grouped = Grouped {
            source: &mut self.source,
            rows: &self.rows,
        };
        let history = self
            .history
            .as_deref_mut()
            .map(|h| h as &mut dyn ChartSource);
        let polled = settle_with_history(&mut self.chart, &mut grouped, history, self.char_width);
        self.effects.extend(polled);
        let mut source = Logged {
            source: &mut grouped,
            reads: Vec::new(),
            count: self.source_count,
        };
        let mut log = Vec::new();
        // With a colour source a column's series is the level before its
        // colour (as last asked for: the frame that first asks for one is
        // labelled as before).
        let series = self.chart.color_level().map(|at| at - 1);
        let history = self
            .history
            .as_deref_mut()
            .map(|h| h as &mut dyn ChartSource);
        let s = frame_with_history(
            &mut self.chart,
            &mut source,
            history,
            self.surface,
            &mut log,
        );
        let name = |key: Key, depth: Option<usize>| {
            let path = source.path(key);
            let at = path.and_then(|p| match depth {
                Some(d) => p.get(d).cloned(),
                None => p.last().cloned(),
            });
            match at {
                Some((_, binnacle_core::Value::Text(text))) => text,
                _ => String::new(),
            }
        };
        let labels = s
            .bars
            .iter()
            .map(|b| (name(b.key, None), name(b.series, series)))
            .collect();
        let frame = ChartFrame {
            generation: s.generation,
            damage: s.damage,
            plot: s.plot,
            bars: s.bars.to_vec(),
            runs: s.runs.to_vec(),
            points: s.points.to_vec(),
            lines: s.lines.to_vec(),
            shown: s.shown,
            texts: s.texts.to_vec(),
            legend: s.legend.to_vec(),
            colors: s.colors.to_vec(),
            tooltip: s.tooltip.cloned(),
            summary: s.summary.clone(),
            unbound: s.unbound.to_vec(),
            unavailable: s.unavailable.to_vec(),
            not_applied: s.not_applied.to_vec(),
            arcs: s.arcs.to_vec(),
            tracks: s.tracks.to_vec(),
            bands: s.bands.to_vec(),
            thumb: s.thumb,
            scrollbar: s.scrollbar,
            vertical: s.vertical,
            labels,
            reads: source.reads.clone(),
        };
        self.reads.extend(frame.reads.iter().cloned());
        self.effects.extend(log);
        frame
    }

    /// Changes `column` of row `row` in place, as an edit does: the
    /// source's Change Notices go to the chart.
    pub fn edit(&mut self, row: usize, column: Key, change: impl FnOnce(&mut R)) {
        change(&mut self.rows[row]);
        for (axis, notice) in self.source.edited(&self.rows, row, column) {
            self.chart.notice(axis, notice);
        }
    }

    /// Sends the chart `action`, as the host's keymap maps a key.
    pub fn act(&mut self, action: binnacle_core::Action) {
        self.chart.action(&action);
    }

    /// The Effects emitted since the last call, other than the ones the
    /// harness answers (View Specs and text to measure).
    pub fn take_effects(&mut self) -> Vec<ChartEffect> {
        self.settle();
        std::mem::take(&mut self.effects)
            .into_iter()
            .filter(|e| {
                !matches!(
                    e,
                    ChartEffect::ViewRequested(_)
                        | ChartEffect::MeasureText(_)
                        | ChartEffect::Locate(_)
                        | ChartEffect::HistoryRequested(_)
                )
            })
            .collect()
    }

    /// Deletes row `row`, as a delete on a live feed does: the source's
    /// `Removed` goes to the chart.
    pub fn remove(&mut self, row: usize) {
        self.rows.remove(row);
        let notices = self.source.source_mut().removed(&self.rows, &[row]);
        self.source.refresh(&self.rows);
        for (axis, notice) in notices {
            self.chart.notice(axis, notice);
        }
    }

    /// The rows are now `rows`, as after upserts and deletes on a live
    /// feed: the groups are worked out again and both axes `Reset`, as
    /// `DescribedSource` does.
    pub fn replace(&mut self, rows: Vec<R>) {
        self.rows = rows;
        self.source.source_mut().replaced(&self.rows, None);
        self.source.refresh(&self.rows);
        for axis in Axis::ALL {
            let count = self.source.count(axis);
            self.chart.notice(axis, ChangeNotice::Reset(count));
        }
    }
}
