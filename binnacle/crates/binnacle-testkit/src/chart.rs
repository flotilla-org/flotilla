//! Feeding a [`Chart`] from a grouped Table Source, as a host does: the
//! chart's View Spec goes to the source, the source's Change Notices come
//! back, and each frame's Windows are filled with Keys, the group values
//! as labels and the pivot's figures as values. For the scenario harness
//! and demos; behind `fake-tables`.

use std::ops::Range;

use binnacle_chart::{
    BarMark, Chart, ChartDamage, ChartEffect, ChartSnapshot, LegendEntry, Surface, TextPlacement,
    TextStyle,
};
use binnacle_core::{Axis, ChangeNotice, Key, Position, Rect, ViewSpec};
use binnacle_described::DescribedSource;
use binnacle_format::Value;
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
/// `MeasureText` with each character one `char_width` wide.
pub fn settle(chart: &mut Chart, source: &mut impl ChartSource, char_width: f32) {
    while let Some(effect) = chart.poll_effect() {
        match effect {
            ChartEffect::ViewRequested(spec) => {
                for (axis, notice) in source.view(&spec).notices {
                    chart.notice(axis, notice);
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
}

/// Runs one frame on `surface`: settles the Effects, fills the Windows the
/// chart asks for and the values where they meet, and takes the Snapshot.
pub fn frame<'c>(
    chart: &'c mut Chart,
    source: &mut impl ChartSource,
    surface: Surface,
) -> ChartSnapshot<'c> {
    settle(chart, source, 1.0);
    let requests = chart.begin_frame(surface);
    for (axis, range) in [(Axis::Cols, requests.cols), (Axis::Rows, requests.rows)] {
        let Some(range) = range else { continue };
        let keys = source.keys(axis, range.clone());
        chart.set_window(axis, range.start, &keys);
        let labels: Vec<Value> = keys.iter().map(|&k| label(source, k)).collect();
        chart.set_labels(axis, range.start, &labels);
    }
    if let Some((rows, cols)) = chart.missing_values() {
        let row_keys = source.keys(Axis::Rows, rows.clone());
        let col_keys = source.keys(Axis::Cols, cols.clone());
        let values: Vec<Value> = (row_keys.iter())
            .flat_map(|&r| col_keys.iter().map(move |&c| (r, c)))
            .map(|(r, c)| figure_value(source.figure(r, c)))
            .collect();
        chart.set_values(rows.start, cols.start, col_keys.len(), &values);
    }
    chart.snapshot()
}

/// One frame's Snapshot, owned, with each bar's labels.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartFrame {
    pub generation: binnacle_core::Generation,
    pub damage: ChartDamage,
    pub plot: Rect,
    pub bars: Vec<BarMark>,
    pub texts: Vec<TextPlacement>,
    pub legend: Vec<LegendEntry>,
    /// Each bar's band label and series label (empty without one), parallel
    /// to `bars`.
    pub labels: Vec<(String, String)>,
}

impl ChartFrame {
    /// The bar whose band and series are labelled so.
    pub fn bar(&self, band: &str, series: &str) -> Option<&BarMark> {
        (self.labels.iter())
            .position(|(b, s)| b == band && s == series)
            .map(|i| &self.bars[i])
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
}

impl<R> ChartScenario<R> {
    pub fn new(rows: Vec<R>, source: GroupedMemory<R>, chart: Chart, surface: Surface) -> Self {
        ChartScenario {
            rows,
            source,
            chart,
            surface,
            char_width: 1.0,
        }
    }

    /// Hands over the chart's Effects, as a host does between frames.
    pub fn settle(&mut self) {
        let mut source = Grouped {
            source: &mut self.source,
            rows: &self.rows,
        };
        settle(&mut self.chart, &mut source, self.char_width);
    }

    /// Runs one frame and returns its Snapshot.
    pub fn frame(&mut self) -> ChartFrame {
        let mut source = Grouped {
            source: &mut self.source,
            rows: &self.rows,
        };
        settle(&mut self.chart, &mut source, self.char_width);
        let s = frame(&mut self.chart, &mut source, self.surface);
        let name = |key: Key| match source.path(key).and_then(|p| p.last().cloned()) {
            Some((_, binnacle_core::Value::Text(text))) => text,
            _ => String::new(),
        };
        let labels = s
            .bars
            .iter()
            .map(|b| (name(b.key), name(b.series)))
            .collect();
        ChartFrame {
            generation: s.generation,
            damage: s.damage,
            plot: s.plot,
            bars: s.bars.to_vec(),
            texts: s.texts.to_vec(),
            legend: s.legend.to_vec(),
            labels,
        }
    }

    /// Changes `column` of row `row` in place, as an edit does: the
    /// source's Change Notices go to the chart.
    pub fn edit(&mut self, row: usize, column: Key, change: impl FnOnce(&mut R)) {
        change(&mut self.rows[row]);
        for (axis, notice) in self.source.edited(&self.rows, row, column) {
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
