//! Charts on a continuous axis: a time series over time, a histogram over
//! numbers. Their marks are placed by value along x, not in bands: the
//! chart reads every row (or bucket, or bin) its filter keeps, and a time
//! series's filter holds only the window it shows, plus overscan.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use binnacle_core::{AggregateValue, Comparison, Condition, Grouping, Key, Level, Rect, Scalar};
use binnacle_format::interval::{
    self, Step, fixed_offset, interval_start, local_start, parse_bucket_label,
};
use binnacle_format::{FixedOffset, FormatOptions, Role, Timestamp, Value, Zone, format_stable};

use super::detail::Figures;
use super::{Chart, Geometry, Marks, number};
use crate::scale::{Scale, nice};
use crate::snapshot::{
    BUSY_LINE_WIDTH, BUSY_LINES, BarMark, Extent, LINE_WIDTH, LegendEntry, LineMark, MarkFlags,
    MarkId, PointMark, TextPlacement, dash_of,
};
use crate::spec::{Bins, ChartSpec, Fill, SeriesStyle, TimeWindow};
use crate::text::TextStyle;

/// The bit set in the Keys the chart makes itself: a raw series's, and a
/// filled bucket's, which no source names.
const MADE: u64 = 1 << 62;

/// The most buckets or bins the chart fills between those with rows.
const MAX_FILLED: usize = 100_000;

/// The share of a bucket its bars fill, centred.
const BAR_SHARE: f64 = 0.8;

/// A Key of the chart's own making from `parts`.
pub(super) fn made_key(parts: impl Hash) -> Key {
    let mut h = DefaultHasher::new();
    parts.hash(&mut h);
    Key(MADE | (h.finish() >> 2))
}

/// One value along x: a row's, a bucket's or a bin's.
#[derive(Clone, Debug)]
pub(super) struct Datum {
    pub key: Key,
    /// Where it lies: a time in milliseconds since the epoch, or a number.
    pub x: f64,
    /// Where its bucket or bin ends; `x` for a row.
    pub end: f64,
    pub value: Option<Value>,
    /// A pixel-wide bucket's figures; its `value` is its last.
    pub figures: Option<Figures>,
}

impl Datum {
    pub fn y(&self) -> Option<f64> {
        self.value.as_ref().and_then(number)
    }
}

/// One series along x: a column of the pivot, or in a raw series one
/// measure for one value of the series field.
#[derive(Clone, Debug)]
pub(super) struct Line {
    pub key: Key,
    pub title: String,
    /// Its series field's value, for a drill-down.
    pub label: Option<Value>,
    /// Which of the spec's values it shows.
    pub measure: usize,
    pub data: Vec<Datum>,
}

/// A time series's state over time: the window the spec or host set, the
/// one shown (the same, or one the user zoomed or panned to), and the
/// range of rows last asked for.
#[derive(Clone, Debug, Default)]
pub(super) struct Time {
    pub default: Option<TimeWindow>,
    pub window: Option<TimeWindow>,
    /// From and to, in milliseconds, with overscan.
    pub requested: Option<(f64, f64)>,
}

/// A bucket's zone: a fixed offset, else the chart's.
struct BucketZone<'a>(Option<FixedOffset>, &'a dyn Zone);

impl Zone for BucketZone<'_> {
    fn offset_at(&self, at: Timestamp) -> i32 {
        match self.0 {
            Some(fixed) => fixed.0,
            None => self.1.offset_at(at),
        }
    }
}

/// A time in milliseconds since the epoch as a Timestamp.
pub(super) fn at_ms(ms: f64) -> Timestamp {
    // Whole milliseconds apart from the fraction: a nanosecond count past
    // 2^53 is not exact in an f64.
    let whole = ms.floor();
    let nanos = ((ms - whole) * 1e6).round() as i128;
    Timestamp::from_unix_nanos(whole as i128 * 1_000_000 + nanos)
}

pub(super) fn ms_of(t: Timestamp) -> f64 {
    // Whole milliseconds apart from the fraction, as `at_ms` takes them.
    let nanos = t.unix_nanos();
    nanos.div_euclid(1_000_000) as f64 + nanos.rem_euclid(1_000_000) as f64 / 1e6
}

/// The median gap between neighbours along x, if there are two.
fn median_spacing(data: &[Datum]) -> Option<f64> {
    let mut gaps: Vec<f64> = (data.windows(2))
        .map(|w| w[1].x - w[0].x)
        .filter(|d| *d > 0.0)
        .collect();
    if gaps.is_empty() {
        return None;
    }
    gaps.sort_by(f64::total_cmp);
    Some(gaps[gaps.len() / 2])
}

/// The round time steps x ticks take, in seconds; a day or longer steps
/// by local days, then months.
const TIME_STEPS: [i64; 22] = [
    1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10_800, 21_600, 43_200, 86_400,
    172_800, 604_800, 1_209_600, 2_678_400,
];

impl Chart {
    /// The zone an interval bucket names its groups in: a fixed offset by
    /// its name, any other the chart's own.
    fn bucket_zone(&self) -> BucketZone<'_> {
        let name = match &self.applied {
            ChartSpec::TimeSeries(ts) => ts.bucket.as_ref().and_then(|b| b.params.get(1)),
            _ => None,
        };
        BucketZone(
            name.and_then(|n| fixed_offset(n)).map(FixedOffset),
            &*self.zone,
        )
    }

    /// A time series's bucket step.
    fn bucket_step(&self) -> Option<Step> {
        match &self.applied {
            ChartSpec::TimeSeries(ts) => ts
                .bucket
                .as_ref()
                .filter(|b| b.name == "interval")
                .and_then(|b| b.params.first())
                .and_then(|d| Step::parse(d)),
            _ => None,
        }
    }

    /// A time value, read as milliseconds since the epoch: a date, or a
    /// bucket's name in its zone.
    pub(super) fn time_of(&self, value: &Value) -> Option<f64> {
        match value {
            Value::DateTime(t) => Some(ms_of(*t)),
            Value::Text(t) => {
                let local = parse_bucket_label(t)?;
                Some(local_start(&self.bucket_zone(), local) as f64)
            }
            Value::Int(n) => Some(*n as f64),
            _ => None,
        }
    }

    /// A histogram's bin width: its spec's, or one worked out from the
    /// values' range once read.
    pub(super) fn bin_width(&self) -> Option<f64> {
        match &self.applied {
            ChartSpec::Histogram(h) => match h.bins.usable() {
                Bins::Width(w) => Some(w),
                Bins::Count(_) => self.bins,
            },
            _ => None,
        }
    }

    /// The Grouping the chart asks for now: a histogram binned by count
    /// first asks for its values' least and greatest, to choose a width.
    pub(super) fn current_grouping(&self) -> Option<Grouping> {
        match &self.applied {
            ChartSpec::Histogram(h) => Some(match self.bin_width() {
                Some(width) => self.applied.binned(width),
                None => {
                    let mut g = Grouping::default();
                    g.col_levels = vec![Level::Values];
                    g.values = vec![
                        AggregateValue::of(h.value, "minimum"),
                        AggregateValue::of(h.value, "maximum"),
                    ];
                    g
                }
            }),
            _ => self.applied.view_spec().grouping,
        }
    }

    /// Whether a histogram is still asking for its range.
    pub(super) fn probing(&self) -> bool {
        matches!(self.applied, ChartSpec::Histogram(_)) && self.bin_width().is_none()
    }

    /// A probing histogram's range came: choose round bins, about the
    /// count asked for, and ask for them.
    pub(super) fn probed(&mut self) {
        let ChartSpec::Histogram(h) = &self.applied else {
            return;
        };
        let Bins::Count(n) = h.bins.usable() else {
            return;
        };
        let (Some(lo), Some(hi)) = (
            self.values
                .first()
                .cloned()
                .flatten()
                .as_ref()
                .and_then(number),
            self.values
                .get(1)
                .cloned()
                .flatten()
                .as_ref()
                .and_then(number),
        ) else {
            return;
        };
        let range = (hi - lo).abs();
        let width = match range > 0.0 && range.is_finite() {
            true => nice(range / f64::from(n.max(1))),
            false => 1.0,
        };
        self.bins = Some(width);
        self.request_view();
    }

    /// The range Condition on a time series's time: the rows of the
    /// window and its overscan.
    /// Pixel-wide buckets read only the columns the chart lacks.
    pub(super) fn range_condition(&self) -> Vec<Condition> {
        let ChartSpec::TimeSeries(ts) = &self.applied else {
            return Vec::new();
        };
        if self.pixel_width().is_some() {
            return self.pixel_conditions();
        }
        let Some((from, to)) = self.time.requested else {
            return Vec::new();
        };
        let (from, to) = (from.floor() as i64, to.ceil() as i64);
        let comparison = Comparison::Between(Scalar::Date(from), Scalar::Date(to));
        vec![Condition::compare(ts.x, comparison)]
    }

    /// The time a window shows now, in milliseconds: a live one's end is
    /// now snapped up to its bucket's end, or to a dot column, and its
    /// start a bucket or column edge; pixel-wide buckets snap it to a
    /// whole number of them across the plot.
    pub(super) fn window_range(&self, window: &TimeWindow) -> (f64, f64) {
        let range = self.plain_window_range(window);
        match self.pixel_width() {
            Some(w) => self.pixel_window(w, range, window.live()),
            None => range,
        }
    }

    /// The time a window shows, as rows would show it.
    pub(super) fn plain_window_range(&self, window: &TimeWindow) -> (f64, f64) {
        match *window {
            TimeWindow::Range { from, to } => (ms_of(from), ms_of(to)),
            TimeWindow::Last(length) => {
                let zone = self.bucket_zone();
                let now = self.now.unix_millis();
                match self.bucket_step() {
                    Some(step) => {
                        let to = step.next(&zone, interval_start(step, &zone, now));
                        let from = interval_start(step, &zone, length.back(&zone, to));
                        (from as f64, to as f64)
                    }
                    None => {
                        let span = (now - length.back(&zone, now)).max(1) as f64;
                        // Before the host's surface is known, to the
                        // millisecond.
                        let columns = f64::from(self.surface.width * self.surface.dots_x);
                        let column = match columns >= 1.0 {
                            true => span / columns,
                            false => 1.0,
                        };
                        // Past now, which a window ends short of.
                        let to = ((ms_of(self.now) / column).floor() + 1.0) * column;
                        (to - span, to)
                    }
                }
            }
        }
    }

    /// Asks for the rows a time series's window needs, if the last ask
    /// does not cover them: the window and half of it again either side.
    /// A window much narrower than the range asked for, or one that has
    /// moved on (as a live one does) past the range, asks again, so rows
    /// age out through the source's notices.
    pub(super) fn want_range(&mut self) {
        if !matches!(self.applied, ChartSpec::TimeSeries(_)) {
            return;
        }
        let wanted = self.time.window.map(|w| self.window_range(&w));
        if let (Some(w), Some(range)) = (self.pixel_width(), wanted) {
            self.want_pixel_range(w, range);
            return;
        }
        let requested = wanted.map(|(from, to)| {
            let span = (to - from).max(1.0);
            match self.time.requested {
                Some((rf, rt)) if rf <= from && to <= rt && rt - rf <= 4.0 * span => (rf, rt),
                _ => (from - span / 2.0, to + span / 2.0),
            }
        });
        if requested != self.time.requested {
            self.time.requested = requested;
            self.request_view();
        }
    }

    /// The width of the values grid: the raw fields read, else the columns.
    pub(super) fn width(&self) -> usize {
        match &self.raw {
            Some(fields) => fields.len(),
            None => self.cols.keys.len(),
        }
    }

    /// The chart's series along x, from the rows, buckets or bins held,
    /// with empty buckets and bins filled.
    pub(super) fn lines(&self) -> Vec<Line> {
        if self.probing() {
            return Vec::new();
        }
        match (&self.applied, &self.raw) {
            (ChartSpec::TimeSeries(ts), Some(fields)) => {
                let w = fields.len();
                let mut by: HashMap<Key, Line> = HashMap::new();
                // Each measure with a field: its cell among the row's, and
                // its place among the spec's values.
                let measures: Vec<(usize, usize, &AggregateValue)> = (ts.y.iter().enumerate())
                    .filter(|(_, y)| y.value.field.is_some())
                    .enumerate()
                    .map(|(m, (yi, y))| (m, yi, &y.value))
                    .collect();
                let several = measures.len() > 1;
                for (r, &key) in self.read.keys.iter().enumerate() {
                    let cell = |c: usize| self.values.get(r * w + c).cloned().flatten();
                    let Some(x) = cell(0).as_ref().and_then(|v| self.time_of(v)) else {
                        continue;
                    };
                    let label =
                        (ts.series).map(|_| cell(1 + measures.len()).unwrap_or(Value::Null));
                    for &(m, yi, value) in &measures {
                        let text = label.as_ref().map(|l| self.stable(l, ts.series));
                        let series = made_key((text.as_deref(), m));
                        let line = by.entry(series).or_insert_with(|| Line {
                            key: series,
                            title: match (&text, several) {
                                (Some(s), true) => format!("{s} {}", self.value_title(value)),
                                (Some(s), false) => s.clone(),
                                (None, _) => self.field_title(value.field),
                            },
                            label: label.clone(),
                            measure: yi,
                            data: Vec::new(),
                        });
                        line.data.push(Datum {
                            key,
                            x,
                            end: x,
                            value: cell(1 + m),
                            figures: None,
                        });
                    }
                }
                let mut lines: Vec<Line> = by.into_values().collect();
                lines.sort_by(|a, b| a.title.cmp(&b.title));
                for line in &mut lines {
                    line.data.sort_by(|a, b| a.x.total_cmp(&b.x));
                }
                lines
            }
            _ => match self.pixel_width() {
                Some(w) => self.pixel_lines(w),
                None => self.pivot_lines(),
            },
        }
    }

    /// A bucketed series's or a histogram's columns as lines, each bucket
    /// at its start, the empty ones filled.
    fn pivot_lines(&self) -> Vec<Line> {
        let w = self.cols.keys.len();
        let values = self.applied.values();
        let rows: Vec<(Key, f64)> = (self.read.keys.iter().enumerate())
            .filter_map(|(r, &k)| {
                let label = self.labels.get(r)?.as_ref()?;
                let x = match self.applied {
                    ChartSpec::Histogram(_) => match label {
                        Value::Text(t) => t.parse().ok(),
                        other => number(other),
                    },
                    _ => self.time_of(label),
                }?;
                Some((k, x))
            })
            .collect();
        let starts = self.bucket_starts(rows.iter().map(|r| r.1));
        (0..w)
            .map(|c| {
                let fill = match &self.applied {
                    ChartSpec::TimeSeries(ts) => ts.y[c % ts.y.len()].fills(),
                    _ => Fill::Zero,
                };
                let held: HashMap<u64, (Key, Option<Value>)> = (rows.iter().enumerate())
                    .map(|(i, &(k, x))| {
                        let r = self.read.keys.iter().position(|&rk| rk == k).unwrap_or(i);
                        (
                            x.to_bits(),
                            (k, self.values.get(r * w + c).cloned().flatten()),
                        )
                    })
                    .collect();
                let mut previous: Option<Value> = None;
                let data = (starts.windows(2))
                    .map(|se| {
                        let (x, end) = (se[0], se[1]);
                        // A cell no rows meet is as empty as a bucket the
                        // Grouping did not answer.
                        let key = match held.get(&x.to_bits()) {
                            Some((key, Some(v))) if !matches!(v, Value::Null) => {
                                previous = Some(v.clone());
                                return Datum {
                                    key: *key,
                                    x,
                                    end,
                                    value: Some(v.clone()),
                                    figures: None,
                                };
                            }
                            Some((key, None)) => {
                                return Datum {
                                    key: *key,
                                    x,
                                    end,
                                    value: None,
                                    figures: None,
                                };
                            }
                            Some((key, Some(_))) => *key,
                            None => made_key(("filled", x.to_bits())),
                        };
                        Datum {
                            key,
                            x,
                            end,
                            value: match fill {
                                Fill::Zero => Some(Value::UInt(0)),
                                Fill::Gap => Some(Value::Null),
                                Fill::Previous => previous.clone().or(Some(Value::Null)),
                            },
                            figures: None,
                        }
                    })
                    .collect();
                Line {
                    key: self.cols.keys[c],
                    title: match self.applied {
                        ChartSpec::Histogram(_) if self.applied.series().is_none() => {
                            self.value_title(&values[0])
                        }
                        _ => self.legend_text(c),
                    },
                    label: self.cols.labels.get(c).cloned().flatten(),
                    // The values level is innermost (`pivot_cols`), so the
                    // columns cycle through the values in order.
                    measure: c % values.len().max(1),
                    data,
                }
            })
            .collect()
    }

    /// Every bucket or bin start from the first held to past the last, and
    /// across the window a time series shows, then the end of the last;
    /// at most `MAX_FILLED`.
    fn bucket_starts(&self, held: impl Iterator<Item = f64>) -> Vec<f64> {
        let mut held: Vec<f64> = held.filter(|x| x.is_finite()).collect();
        held.sort_by(f64::total_cmp);
        let (Some(&first), Some(&last)) = (held.first(), held.last()) else {
            return Vec::new();
        };
        if let Some(width) = self.bin_width() {
            let n = (((last - first) / width).round() as usize).min(MAX_FILLED);
            return (0..=n + 1).map(|i| first + i as f64 * width).collect();
        }
        let Some(step) = self.bucket_step() else {
            // No bucket to step by: the starts held, each ending at the next.
            let mut starts = held.clone();
            starts.dedup();
            let end = starts.last().copied().unwrap_or(0.0) + 1.0;
            starts.push(end);
            return starts;
        };
        let zone = self.bucket_zone();
        let (mut lo, mut to) = (first, last);
        if let Some(window) = &self.time.window {
            let (from, end) = self.window_range(window);
            (lo, to) = (lo.min(from), end);
        }
        let mut at = interval_start(step, &zone, lo.floor() as i64);
        let mut starts = Vec::new();
        let more = |ms: f64| ms <= last || ms < to;
        while more(at as f64) && starts.len() < MAX_FILLED {
            starts.push(at as f64);
            at = step.next(&zone, at);
        }
        starts.push(at as f64);
        // Held buckets the stepping missed (a zone the host named
        // differently) still show.
        for x in held {
            if !starts.iter().any(|s| s.to_bits() == x.to_bits()) {
                starts.push(x);
            }
        }
        starts.sort_by(f64::total_cmp);
        starts.dedup();
        starts
    }

    /// The title of a field, or its Key where the host gave none.
    pub(super) fn field_title(&self, field: Option<Key>) -> String {
        match field {
            Some(k) => {
                (self.fields.get(&k)).map_or_else(|| format!("#{}", k.0), |f| f.title.clone())
            }
            None => "Count".to_owned(),
        }
    }

    /// Whether the range shown holds its end: the data's range does, a
    /// window does not.
    pub(super) fn closed_domain(&self) -> bool {
        !(matches!(self.applied, ChartSpec::TimeSeries(_)) && self.time.window.is_some())
    }

    /// The range along x the chart shows: its window's, else the data's.
    pub(super) fn domain(&self, lines: &[Line]) -> Option<(f64, f64)> {
        if let (Some(window), ChartSpec::TimeSeries(_)) = (&self.time.window, &self.applied) {
            return Some(self.window_range(window));
        }
        let data = lines.iter().flat_map(|l| l.data.iter());
        let (lo, hi) = data.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), d| {
            (lo.min(d.x), hi.max(d.end))
        });
        if !lo.is_finite() || !hi.is_finite() {
            return None;
        }
        // A single instant shows a second either side.
        Some(match hi > lo {
            true => (lo, hi),
            false => (lo - 1000.0, hi + 1000.0),
        })
    }

    /// Each line's stacked bases and tops by datum, in its value axis's
    /// unit, where the spec stacks: a datum sits on the ones before it at
    /// the same x on the same axis.
    fn stacked(&self, lines: &[Line]) -> Vec<Vec<(f64, Option<f64>)>> {
        let stack = matches!(&self.applied, ChartSpec::TimeSeries(ts) if ts.stack)
            && self.pixel_width().is_none();
        let axes = self.value_axes();
        let mut totals: HashMap<(usize, u64), f64> = HashMap::new();
        (lines.iter())
            .map(|line| {
                let (axis, factor) = axes.of(line.measure);
                (line.data.iter())
                    .map(|d| match (d.y().map(|y| y * factor), stack) {
                        (Some(y), true) => {
                            let base = totals.entry((axis, d.x.to_bits())).or_insert(0.0);
                            let b = *base;
                            *base += y;
                            (b, Some(b + y))
                        }
                        (y, _) => (0.0, y),
                    })
                    .collect()
            })
            .collect()
    }

    /// A continuous chart's plot, value scale and ticks along both axes.
    pub(super) fn lay_out_continuous(&mut self) {
        let lines = self.lines();
        let s = self.surface;
        let (lh, cw) = (self.measurer.line_height(), self.measurer.char_width());
        let legend = lines.len() > 1;
        let top = if legend { lh } else { 0.0 };
        let height = s.height - top - lh;
        let domain = self.domain(&lines);
        if height <= 0.0 || s.width <= 0.0 {
            self.geometry = None;
            return;
        }
        let stacked = self.stacked(&lines);
        let closed = self.closed_domain();
        let within = |d: &Datum| domain.is_some_and(|(lo, hi)| shows(d, lo, hi, closed));
        let axes = self.value_axes();
        let tops = |axis: usize| -> Vec<f64> {
            (lines.iter().zip(&stacked))
                .filter(|(l, _)| axes.of(l.measure).0 == axis)
                .flat_map(|(l, s)| {
                    let factor = axes.of(l.measure).1;
                    (l.data.iter().zip(s)).filter(|(d, _)| within(d)).flat_map(
                        move |(d, &(_, top))| match d.figures {
                            Some(f) => vec![f.low.map(|v| v * factor), f.high.map(|v| v * factor)],
                            None => vec![top],
                        },
                    )
                })
                .flatten()
                .collect()
        };
        let intervals = (height / (2.0 * lh)).floor().max(1.0) as usize;
        // Lines and points of measures that neither sum nor count span
        // their values; anything filled or stacked starts at zero.
        let filled = match &self.applied {
            ChartSpec::TimeSeries(ts) => {
                ts.stack || ts.style != SeriesStyle::Line && ts.style != SeriesStyle::Points
            }
            _ => true,
        };
        let scale_for = |axis: usize| {
            let values = tops(axis);
            match filled || axes.zero[axis] {
                true => Scale::new(values.into_iter(), intervals),
                false => {
                    let (lo, hi) = (values.iter())
                        .filter(|v| v.is_finite())
                        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
                            (lo.min(v), hi.max(v))
                        });
                    match lo <= hi {
                        true => Scale::span(lo, hi, intervals),
                        false => Scale::new(std::iter::empty(), intervals),
                    }
                }
            }
        };
        let scale = scale_for(0);
        let labels = self.tick_labels(&scale, axes.units[0].clone());
        // A second unit's axis shows once it has a value to place.
        let plotted = |axis| tops(axis).iter().any(|v| v.is_finite());
        let right_axis = (axes.units.len() > 1 && plotted(1)).then(|| {
            let scale = scale_for(1);
            (scale, axes.units[1].clone())
        });
        let right_axis = right_axis.map(|(scale, unit)| {
            let labels = self.tick_labels(&scale, unit);
            (scale, labels)
        });
        let widest = labels.iter().map(|(_, w)| *w).fold(0.0, f32::max);
        let (gx, gy) = match self.measurer.cells() {
            true => (1.0, 1.0),
            false => (s.dots_x, s.dots_y),
        };
        let mut left = ((widest + cw).min(s.width * 0.4) * gx).ceil() / gx;
        if self.pixel_width().is_some() {
            left = left.max(self.lod.left);
            self.lod.left = left;
        }
        let mut right = (s.width * s.dots_x).floor() / s.dots_x;
        if let Some((_, labels)) = &right_axis {
            let widest = labels.iter().map(|(_, w)| *w).fold(0.0, f32::max);
            right = ((right - widest - cw).max(0.0) * gx).floor() / gx;
        }
        let (top, bottom) = ((top * gy).ceil() / gy, ((top + height) * gy).floor() / gy);
        if right <= left || bottom <= top {
            self.geometry = None;
            return;
        }
        let plot = Rect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        };
        let x_ticks = domain.map_or_else(Vec::new, |d| self.x_ticks(d, plot.width));
        self.geometry = Some(Geometry {
            plot,
            scale,
            ticks: labels,
            legend,
            vertical: false,
            scrollbar: None,
            domain,
            x_ticks,
            right: right_axis,
        });
    }

    /// The spacing a raw time series's time field declares between rows:
    /// `Some(None)` for an irregular field, which never breaks on spacing,
    /// `Some(Some(ms))` for an `interval` (a calendar step at its shortest:
    /// a day, a week, 28 days a month), `None` where it declares neither.
    fn declared_spacing(&self) -> Option<Option<f64>> {
        // Buckets have their spans; only rows break on spacing.
        let ChartSpec::TimeSeries(ts) = &self.applied else {
            return None;
        };
        if !ts.raw() {
            return None;
        }
        let facts = &self.fields.get(&ts.x)?.facts;
        if facts.irregular {
            return Some(None);
        }
        const DAY: f64 = 86_400_000.0;
        Some(Some(match facts.interval? {
            // No spacing at all is none declared.
            Step::Millis(ms) if ms <= 0 => return None,
            Step::Millis(ms) => ms as f64,
            Step::Days(n) => n as f64 * DAY,
            Step::Weeks(n) => n as f64 * 7.0 * DAY,
            Step::Months(n) => n as f64 * 28.0 * DAY,
        }))
    }

    /// The ticks along x that fit `width`, each a value and its label with
    /// its width: round times, or round numbers.
    pub(super) fn x_ticks(&mut self, (lo, hi): (f64, f64), width: f32) -> Vec<(f64, String, f32)> {
        let cw = self.measurer.char_width();
        let span = hi - lo;
        if span <= 0.0 || width <= 0.0 {
            return Vec::new();
        }
        if matches!(self.applied, ChartSpec::Histogram(_)) {
            for intervals in (1..=12).rev() {
                let scale = Scale::span(lo, hi, intervals);
                let ticks: Vec<(f64, String, f32)> = (scale.ticks.iter())
                    .filter(|t| **t >= lo && **t <= hi)
                    .map(|&t| {
                        let options = FormatOptions {
                            decimals: Some(scale.decimals()),
                            ..FormatOptions::default()
                        };
                        let text = format_stable(
                            &Value::Number(t),
                            None,
                            Role::None,
                            &options,
                            &self.ctx(),
                        )
                        .text;
                        let w = self.measurer.width(&text, TextStyle::Tick);
                        (t, text, w)
                    })
                    .collect();
                if fits(&ticks, lo, span, width, cw) {
                    return ticks;
                }
            }
            return Vec::new();
        }
        for &step in &TIME_STEPS {
            let step = match step {
                s if s >= 2_678_400 => Step::Months(1),
                s if s >= 86_400 => Step::Days(s / 86_400),
                s => Step::Millis(s * 1000),
            };
            let per = step.span().unwrap_or(1) as f64;
            if span / per > f64::from(width) {
                continue;
            }
            let zone: &dyn Zone = &*self.zone;
            let mut at = interval_start(step, zone, lo.floor() as i64);
            let mut times = Vec::new();
            while (at as f64) <= hi && times.len() <= 64 {
                if (at as f64) >= lo {
                    times.push(at);
                }
                at = step.next(zone, at);
            }
            let ticks: Vec<(f64, String, f32)> = (times.into_iter())
                .map(|t| {
                    let text = self.time_tick(t, step);
                    let w = self.measurer.width(&text, TextStyle::Tick);
                    (t as f64, text, w)
                })
                .collect();
            if fits(&ticks, lo, span, width, cw) {
                return ticks;
            }
        }
        Vec::new()
    }

    /// A time tick's label: the part of its Stable Text the step needs, the
    /// time of day under a day, the date from a day on.
    fn time_tick(&self, ms: i64, step: Step) -> String {
        let text = format_stable(
            &Value::DateTime(Timestamp::from_unix_millis(ms)),
            None,
            Role::None,
            &FormatOptions::default(),
            &self.ctx(),
        )
        .text;
        let (date, time) = text.split_once(' ').unwrap_or((&text, ""));
        match step {
            Step::Millis(n) if n < 60_000 && !time.is_empty() => {
                let local = interval::local(&*self.zone, ms).rem_euclid(60_000) / 1000;
                format!("{time}:{local:02}")
            }
            Step::Millis(_) if !time.is_empty() => time.to_owned(),
            _ => date.to_owned(),
        }
    }

    /// A value along x as Stable Text: a time, or a number.
    pub(super) fn x_text(&self, d: &Datum) -> String {
        match self.applied {
            ChartSpec::Histogram(_) => {
                let n = |v: f64| {
                    let options = FormatOptions::default();
                    format_stable(&Value::Number(v), None, Role::None, &options, &self.ctx()).text
                };
                format!("{} to {}", n(d.x), n(d.end))
            }
            // A pixel-wide bucket's span, to the millisecond, the end's
            // date only where it differs.
            _ if d.figures.is_some() => {
                let label = |ms: f64| {
                    let at = Timestamp::from_unix_millis(ms as i64);
                    interval::bucket_label(ms as i64, self.zone.offset_at(at))
                };
                let (start, end) = (label(d.x), label(d.end));
                let end = match (start.split_once(' '), end.split_once(' ')) {
                    (Some((a, _)), Some((b, time))) if a == b => time.to_owned(),
                    _ => end,
                };
                format!("{start} to {end}")
            }
            _ => {
                let options = FormatOptions::default();
                let at = Value::DateTime(at_ms(d.x));
                format_stable(&at, None, Role::None, &options, &self.ctx()).text
            }
        }
    }

    /// Where `x` falls across the plot.
    pub(super) fn x_at(g: &Geometry, x: f64) -> f32 {
        let Some((lo, hi)) = g.domain else {
            return g.plot.x;
        };
        let share = (x - lo) / (hi - lo).max(f64::MIN_POSITIVE);
        g.plot.x + (f64::from(g.plot.width) * share) as f32
    }

    /// The value along x at `px` across the plot.
    pub(super) fn x_of(g: &Geometry, px: f32) -> Option<f64> {
        let (lo, hi) = g.domain?;
        let share = f64::from((px - g.plot.x) / g.plot.width.max(f32::MIN_POSITIVE));
        Some(lo + (hi - lo) * share)
    }

    /// How a mark on a continuous axis is flagged: a raw mark is a row, so
    /// its row's pick shows; any other is a slice.
    pub(super) fn point_flags(&self, mark: MarkId, pending: bool) -> MarkFlags {
        let raw = self.raw.is_some();
        MarkFlags {
            pending,
            hovered: self.hovered == Some(mark),
            focused: self.mark_focus.is_some_and(|f| f.mark == mark),
            picked: match raw {
                true => self.picks.contains(&mark.key),
                false => self.slices.contains(&mark),
            },
        }
    }

    /// A continuous chart's marks: points and lines for a time series,
    /// bars for its bars style and a histogram, with ticks and legend.
    pub(super) fn continuous_marks(&mut self, g: &Geometry, marks: &mut Marks) {
        let lines = self.lines();
        self.refocus_marks(&lines, g);
        let stacked = self.stacked(&lines);
        let s = self.surface;
        let (lh, cw) = (self.measurer.line_height(), self.measurer.char_width());
        let snap_x = |v: f32| (v * s.dots_x).round() / s.dots_x;
        let snap_y = |v: f32| (v * s.dots_y).round() / s.dots_y;
        let (plot, scale) = (g.plot, &g.scale);
        let bottom = plot.y + plot.height;
        let axes = self.value_axes();
        let at_on = |axis: usize, v: f64| snap_y(g.scale_of(axis).at(v, plot.y, bottom));
        let at = |v: f64| at_on(0, v);
        let (style, stack) = match &self.applied {
            ChartSpec::TimeSeries(ts) => (ts.style, ts.stack),
            _ => (SeriesStyle::Bars, false),
        };
        let Some((lo, hi)) = g.domain else { return };
        let bars = style == SeriesStyle::Bars;
        let side = if bars && !stack {
            lines.len().max(1)
        } else {
            1
        };
        // Points sit at the middle of the device column they fall in, so
        // a pixel-wide bucket and the rows it holds share their column.
        let columns = (f64::from(plot.width) * f64::from(s.dots_x))
            .round()
            .max(1.0);
        let column = |x: f64| ((x - lo) * columns / (hi - lo).max(f64::MIN_POSITIVE)).floor();
        let pixel = self.pixel_width().map(|w| w as f64);
        let closed = self.closed_domain();
        let declared = self.declared_spacing();
        // Past a few line series, strokes widen so each stays clear.
        let drawn = lines.len();
        let width = match drawn > BUSY_LINES {
            true => BUSY_LINE_WIDTH,
            false => LINE_WIDTH,
        };
        for (i, (line, bases)) in lines.iter().zip(&stacked).enumerate() {
            let series = line.label.as_ref().map(super::timeline::identity);
            let paint = self
                .series_paint(line.key, &line.title, series.as_deref())
                .0;
            let variant = paint.variant();
            let (axis, factor) = axes.of(line.measure);
            let at = |v: f64| at_on(axis, v);
            let start = marks.points.len();
            let spacing = match (pixel, declared) {
                (Some(w), _) => mean_spacing(&line.data, w),
                (None, Some(declared)) => declared,
                (None, None) => median_spacing(&line.data),
            };
            let mut gap = false;
            let mut last: Option<f64> = None;
            for (d, &(base, top)) in line.data.iter().zip(bases) {
                if !shows(d, lo, hi, closed) {
                    continue;
                }
                let id = MarkId {
                    key: d.key,
                    series: line.key,
                };
                let pending = d.value.is_none();
                let Some(top) = top else {
                    gap |= !pending;
                    continue;
                };
                if bars {
                    // A bucket's or bin's span; a raw row's spacing.
                    let span = match (d.end > d.x, spacing) {
                        (true, _) => d.end - d.x,
                        (false, Some(sp)) => sp,
                        (false, None) => (hi - lo) / 100.0,
                    };
                    let (x0, share) = match self.applied {
                        ChartSpec::Histogram(_) if side == 1 => (d.x, 1.0),
                        _ => (d.x + span * (1.0 - BAR_SHARE) / 2.0, BAR_SHARE),
                    };
                    let slot = span * share / side as f64;
                    let x0 = x0 + slot * (i % side) as f64;
                    let px0 = snap_x(Self::x_at(g, x0)).max(plot.x);
                    let px1 = snap_x(Self::x_at(g, x0 + slot)).min(plot.x + plot.width);
                    if px1 <= px0 {
                        continue;
                    }
                    let (yt, yb) = (at(top), at(base));
                    marks.bars.push(BarMark {
                        variant,
                        rect: Rect {
                            x: px0,
                            y: yt.min(yb),
                            width: px1 - px0,
                            height: (yt - yb).abs(),
                        },
                        key: d.key,
                        series: line.key,
                        value: d.y(),
                        paint,
                        flags: self.point_flags(id, pending),
                    });
                    continue;
                }
                let col = match column(d.x) {
                    // The data's last row, at the end of a closed range.
                    c if closed && c == columns => columns - 1.0,
                    c => c,
                };
                if col < 0.0 || col >= columns {
                    continue;
                }
                // Rows break past twice their usual spacing; pixel-wide
                // buckets where the empty columns between them span more
                // than twice their rows' mean spacing.
                let spaced = match (self.raw.is_some(), pixel, last, spacing) {
                    (true, _, Some(prev), Some(sp)) => d.x - prev > 2.0 * sp,
                    (false, Some(w), Some(prev), Some(sp)) => d.x - prev - w > 2.0 * sp,
                    _ => false,
                };
                let extent = d.figures.map(|f| {
                    let y = |v: Option<f64>| v.map_or(at(top), |v| at(v * factor));
                    Extent {
                        first: y(f.first),
                        low: y(f.low),
                        high: y(f.high),
                    }
                });
                marks.points.push(PointMark {
                    x: plot.x + ((col + 0.5) / f64::from(s.dots_x)) as f32,
                    y: at(top),
                    base: at(base),
                    key: d.key,
                    series: line.key,
                    value: d.y(),
                    paint,
                    flags: self.point_flags(id, pending),
                    gap: marks.points.len() > start && (gap || spaced),
                    extent,
                });
                gap = false;
                last = Some(d.x);
            }
            if !bars {
                marks.lines.push(LineMark {
                    series: line.key,
                    paint,
                    variant,
                    width,
                    dash: dash_of(variant, width),
                    start,
                    end: marks.points.len(),
                    style,
                });
            }
        }
        for (t, (text, width)) in scale.ticks.iter().zip(g.ticks.iter().cloned()) {
            let y = (at(*t) - lh / 2.0).clamp(0.0, (bottom - lh).max(0.0));
            marks.texts.push(TextPlacement {
                x: (plot.x - cw - width).max(0.0),
                y,
                width,
                text,
                style: TextStyle::Tick,
            });
        }
        // The second unit's ticks, left-aligned after the plot.
        if let Some((right, labels)) = &g.right {
            for (t, (text, width)) in right.ticks.iter().zip(labels.iter().cloned()) {
                let y = (at_on(1, *t) - lh / 2.0).clamp(0.0, (bottom - lh).max(0.0));
                marks.texts.push(TextPlacement {
                    x: plot.x + plot.width + cw,
                    y,
                    width,
                    text,
                    style: TextStyle::Tick,
                });
            }
        }
        let (lo_x, span_x) = (lo, (hi - lo).max(f64::MIN_POSITIVE));
        for (x, text, width) in g.x_ticks.iter().cloned() {
            let share = ((x - lo_x) / span_x) as f32;
            let x = plot.x + tick_left(share, width, plot.width);
            marks.texts.push(TextPlacement {
                text,
                x,
                y: bottom,
                width,
                style: TextStyle::Tick,
            });
        }
        if g.legend {
            let mut x = 0.0;
            for line in &lines {
                let width = self.measurer.width(&line.title, TextStyle::Legend);
                let end = x + cw * 2.0 + width;
                if end > s.width {
                    break;
                }
                let series = line.label.as_ref().map(super::timeline::identity);
                let paint = self
                    .series_paint(line.key, &line.title, series.as_deref())
                    .0;
                marks.legend.push(LegendEntry {
                    variant: paint.variant(),
                    swatch: Rect {
                        x,
                        y: 0.0,
                        width: cw,
                        height: lh,
                    },
                    paint,
                });
                marks.texts.push(TextPlacement {
                    text: line.title.clone(),
                    x: x + cw * 2.0,
                    y: 0.0,
                    width,
                    style: TextStyle::Legend,
                });
                x = end + cw * 2.0;
            }
        }
    }
}

/// The mean spacing of the rows pixel-wide buckets `w` wide hold: at most
/// the span from the first bucket's start to the last one's end over one
/// less than their rows, so it is never below the rows' own.
fn mean_spacing(data: &[Datum], w: f64) -> Option<f64> {
    let rows: u64 = data.iter().filter_map(|d| d.figures).map(|f| f.count).sum();
    let (first, last) = (data.first()?, data.last()?);
    (rows > 1).then(|| (last.x + w - first.x) / (rows - 1) as f64)
}

/// Whether a datum shows in the range from `lo` to `hi`: a row inside it,
/// a bucket or bin that overlaps it. A window's end is the next one's
/// start, so it holds none of it (`closed` false); the range of the data
/// shown whole holds its last row.
pub(super) fn shows(d: &Datum, lo: f64, hi: f64, closed: bool) -> bool {
    let before_end = d.x < hi || (closed && d.x == hi);
    before_end && (d.x >= lo || d.end > lo)
}

/// Where a tick label centred at `share` of `width` starts, kept inside it.
pub(super) fn tick_left(share: f32, label: f32, width: f32) -> f32 {
    (share * width - label / 2.0).clamp(0.0, (width - label).max(0.0))
}

/// Whether ticks at these values, labelled so, fit `width` where they are
/// placed, a character apart.
fn fits(ticks: &[(f64, String, f32)], lo: f64, span: f64, width: f32, cw: f32) -> bool {
    let left = |t: &(f64, String, f32)| tick_left(((t.0 - lo) / span) as f32, t.2, width);
    (ticks.windows(2)).all(|w| left(&w[0]) + w[0].2 + cw <= left(&w[1]))
}
