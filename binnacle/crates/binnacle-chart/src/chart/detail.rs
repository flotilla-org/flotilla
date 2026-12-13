//! Level of detail. A raw time series draws its rows while they are at
//! most one a logical column, and past that buckets one device column
//! wide, each with its first, last, minimum and maximum (M4), which draw
//! the same pixels as every row would. It switches to buckets above
//! [`TO_BUCKETS`] rows a column and back below [`TO_ROWS`], at a frame
//! boundary, unless the spec pins one ([`Detail`]).
//!
//! Buckets start on whole multiples of their width from the epoch, so
//! their edges stay put as the window moves: the chart keeps the buckets it
//! has, and asks the source only for the columns it lacks.

use std::collections::{BTreeMap, HashMap};

use binnacle_core::{AggregateValue, Bucket, Comparison, Condition, Grouping, Key, Level, Scalar};
use binnacle_format::Value;

use super::series::{Datum, Line, made_key};
use super::{Chart, Cols, Read, number};
use crate::spec::{ChartSpec, Detail, pivot_cols};

/// Rows a logical column past which an `auto` series buckets, and past
/// which one pinned to rows is dense.
pub(super) const TO_BUCKETS: f64 = 1.0;
/// Rows a logical column below which a bucketed `auto` series draws rows
/// again.
pub(super) const TO_ROWS: f64 = 0.7;

/// The level of detail in use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Rows,
    /// Buckets this many milliseconds wide, one device column each.
    Buckets(i64),
}

/// A pixel-wide bucket's figures for one measure of one series.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Figures {
    pub first: Option<f64>,
    pub last: Option<f64>,
    pub low: Option<f64>,
    pub high: Option<f64>,
    /// The series' rows in the bucket.
    pub count: u64,
}

/// One bucket of one line.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub line: Key,
    pub title: String,
    pub label: Option<Value>,
    /// Which of the spec's measures: the rows are counted on the first.
    pub measure: usize,
    pub figures: Figures,
}

/// The state of a chart's level of detail.
#[derive(Clone, Debug, Default)]
pub(super) struct Lod {
    pub mode: Mode,
    /// Pinned to rows and past the threshold.
    pub dense: bool,
    /// Buckets read for an earlier ask, by start: what the view no longer
    /// holds but the window still shows.
    pub cache: BTreeMap<i64, Vec<Held>>,
    /// The milliseconds whose buckets the cache holds, settled (none of
    /// them still filling at the live edge), from and to.
    pub covered: Option<(i64, i64)>,
    /// The milliseconds the view's condition holds now, from and to.
    pub asked: Option<(i64, i64)>,
    /// The widest left margin laid out at this width. The window spans a
    /// whole number of the plot's columns, the labels down its left side
    /// the values in the window, and their width the plot's: a margin that
    /// only grows settles them, and keeps the axis still as a live window
    /// moves.
    pub left: f32,
}

/// `ms` as an ISO 8601 duration.
fn duration(ms: i64) -> String {
    match ms % 1000 {
        0 => format!("PT{}S", ms / 1000),
        f => format!("PT{}.{f:03}S", ms / 1000),
    }
}

impl Chart {
    /// Whether the chart chooses its level of detail: a raw time series
    /// showing a window.
    pub(super) fn detailed(&self) -> bool {
        matches!(&self.applied, ChartSpec::TimeSeries(ts) if ts.raw()) && self.time.window.is_some()
    }

    /// The width of the pixel-wide buckets drawn, if they are.
    pub(super) fn pixel_width(&self) -> Option<i64> {
        match self.lod.mode {
            Mode::Buckets(w) => Some(w),
            Mode::Rows => None,
        }
    }

    /// The plot's device columns: the last layout's, else the surface's.
    pub(super) fn device_columns(&self) -> f64 {
        let s = self.surface;
        let width = self.geometry.as_ref().map_or(s.width, |g| g.plot.width);
        (f64::from(width) * f64::from(s.dots_x)).round().max(1.0)
    }

    /// The plot's logical columns, which the threshold counts in.
    pub(super) fn logical_columns(&self) -> f64 {
        let s = self.surface;
        self.device_columns() * f64::from(s.logical_per_unit()) / f64::from(s.dots_x)
    }

    /// A window `(from, to)` in milliseconds snapped to pixel-wide buckets
    /// `w` wide: a whole number of them across the plot, a live one ending
    /// at the edge past its end, any other starting at the edge before its
    /// start.
    pub(super) fn pixel_window(&self, w: i64, (from, _): (f64, f64), live: bool) -> (f64, f64) {
        let across = self.device_columns() as i64 * w;
        let w = w as f64;
        match live {
            true => {
                // Past now, which the window ends short of.
                let now = super::series::ms_of(self.now);
                let to = ((now / w).floor() + 1.0) * w;
                (to - across as f64, to)
            }
            false => {
                let from = (from / w).floor() * w;
                (from, from + across as f64)
            }
        }
    }

    /// The milliseconds a bucket one device column wide spans, over a
    /// window `span` long: whole, at least one.
    fn width_for(&self, span: f64) -> i64 {
        (span / self.device_columns()).round().max(1.0) as i64
    }

    /// The Grouping pixel-wide buckets `w` wide read: a row per bucket,
    /// a column per series and figure, each measure's first, last, minimum
    /// and maximum, then the series' row count. A source that cannot
    /// answer each figure draws no buckets.
    pub(super) fn pixel_grouping(&self, w: i64) -> Option<Grouping> {
        let ChartSpec::TimeSeries(ts) = &self.applied else {
            return None;
        };
        let mut values = Vec::new();
        // First and last by the series' own time, named, where a source
        // might order by another time field.
        let by = vec![ts.x.0.to_string()];
        for field in ts.y.iter().filter_map(|y| y.value.field) {
            values.push(AggregateValue::of(field, "first").with_params(by.clone()));
            values.push(AggregateValue::of(field, "last").with_params(by.clone()));
            values.push(AggregateValue::of(field, "minimum"));
            values.push(AggregateValue::of(field, "maximum"));
        }
        values.push(AggregateValue::count());
        let mut g = Grouping::default();
        g.row_levels = vec![Level::bucketed(ts.x, Bucket::interval(duration(w), "UTC"))];
        g.col_levels = pivot_cols(ts.series, values.len());
        g.values = values;
        Some(g)
    }

    /// The range Condition pixel-wide buckets read: the columns asked for,
    /// from the first edge up to the last.
    pub(super) fn pixel_conditions(&self) -> Vec<Condition> {
        let (ChartSpec::TimeSeries(ts), Some((from, to))) = (&self.applied, self.lod.asked) else {
            return Vec::new();
        };
        vec![
            Condition::compare(ts.x, Comparison::AtLeast(Scalar::Date(from))),
            Condition::compare(ts.x, Comparison::Less(Scalar::Date(to))),
        ]
    }

    /// Asks for the columns of pixel-wide buckets `w` wide that the window
    /// and its overscan (half the window, in whole buckets, either side)
    /// need and the chart lacks.
    pub(super) fn want_pixel_range(&mut self, w: i64, (from, to): (f64, f64)) {
        let half = (self.device_columns() / 2.0).ceil() as i64 * w;
        let (from, to) = (from as i64, to as i64);
        let needed = (from - half, to + half);
        let span = (to - from).max(1) as f64;
        if let Some((rf, rt)) = self.time.requested {
            let (rf, rt) = (rf as i64, rt as i64);
            // The window still inside what was asked: its overscan serves.
            // Not once what was asked is four windows wide (a zoom in after
            // a zoom out): its buckets are the old width's, and the range
            // would hold far more than the window needs, as for rows.
            if rf <= from && to <= rt && (rt - rf) as f64 <= 4.0 * span {
                return;
            }
        }
        self.settle_buckets(w);
        let lod = &mut self.lod;
        lod.cache
            .retain(|&start, _| start >= needed.0 && start < needed.1);
        lod.covered = lod
            .covered
            .map(|(c0, c1)| (c0.max(needed.0), c1.min(needed.1)))
            .filter(|(c0, c1)| c0 < c1);
        let asked = match lod.covered {
            // The cache holds the start: ask for the rest.
            Some((c0, c1)) if c0 <= needed.0 && c1 < needed.1 => (c1, needed.1),
            // It holds the end.
            Some((c0, c1)) if c0 > needed.0 && c1 >= needed.1 => (needed.0, c0),
            // It holds it all: ask for the last column, which a live
            // window fills.
            Some((c0, c1)) if c0 <= needed.0 && c1 >= needed.1 => (needed.1 - w, needed.1),
            _ => {
                lod.cache.clear();
                lod.covered = None;
                needed
            }
        };
        lod.asked = Some(asked);
        self.time.requested = Some((needed.0 as f64, needed.1 as f64));
        self.request_view();
    }

    /// Moves the buckets the view holds into the cache, if it holds them
    /// all: those the live edge has passed, so no row will join them.
    fn settle_buckets(&mut self, w: i64) {
        let Some((a0, a1)) = self.lod.asked else {
            return;
        };
        let complete = self.read.keys.len() as u64 == self.read.count
            && self.cols.keys.len() as u64 == self.cols.count
            && self.missing_values().is_none();
        if !complete {
            return;
        }
        let edge = match self.time.window {
            Some(window) if window.live() => {
                let now = super::series::ms_of(self.now) as i64;
                now.div_euclid(w) * w
            }
            _ => a1,
        };
        let a1 = a1.min(edge);
        if a1 <= a0 {
            return;
        }
        let viewed = self.viewed_buckets();
        let lod = &mut self.lod;
        lod.cache.retain(|&start, _| start < a0 || start >= a1);
        for (start, held) in viewed {
            if start >= a0 && start < a1 {
                lod.cache.insert(start, held);
            }
        }
        lod.covered = match lod.covered {
            Some((c0, c1)) if c0 <= a1 && a0 <= c1 => Some((c0.min(a0), c1.max(a1))),
            _ => {
                lod.cache.retain(|&start, _| start >= a0 && start < a1);
                Some((a0, a1))
            }
        };
    }

    /// The buckets the view holds now, by start, each line's figures.
    fn viewed_buckets(&self) -> Vec<(i64, Vec<Held>)> {
        let ChartSpec::TimeSeries(ts) = &self.applied else {
            return Vec::new();
        };
        let measures: Vec<&AggregateValue> = (ts.y.iter())
            .filter(|y| y.value.field.is_some())
            .map(|y| &y.value)
            .collect();
        let per = measures.len() * 4 + 1;
        let w = self.cols.keys.len();
        if w == 0 || !w.is_multiple_of(per) {
            return Vec::new();
        }
        let several = measures.len() > 1;
        let mut out = Vec::new();
        for r in 0..self.read.keys.len() {
            let Some(start) = (self.labels.get(r).cloned().flatten())
                .and_then(|l| self.time_of(&l))
                .map(|x| x as i64)
            else {
                continue;
            };
            let cell = |c: usize| self.values.get(r * w + c).cloned().flatten();
            let figure = |c: usize| cell(c).as_ref().and_then(number);
            let mut held = Vec::new();
            for g in 0..w / per {
                let base = g * per;
                let count = figure(base + per - 1).unwrap_or(0.0) as u64;
                if count == 0 {
                    continue;
                }
                let label = ts.series.map(|_| {
                    (self.cols.labels.get(base).cloned().flatten()).unwrap_or(Value::Null)
                });
                let text = label.as_ref().map(|l| self.stable(l, ts.series));
                for (m, value) in measures.iter().enumerate() {
                    let at = base + m * 4;
                    held.push(Held {
                        line: made_key((text.as_deref(), m)),
                        title: match (&text, several) {
                            (Some(s), true) => format!("{s} {}", self.value_title(value)),
                            (Some(s), false) => s.clone(),
                            (None, _) => self.field_title(value.field),
                        },
                        label: label.clone(),
                        measure: m,
                        figures: Figures {
                            first: figure(at),
                            last: figure(at + 1),
                            low: figure(at + 2),
                            high: figure(at + 3),
                            count,
                        },
                    });
                }
            }
            out.push((start, held));
        }
        out
    }

    /// Every bucket held, the view's and the cache's, by start.
    fn held_buckets(&self) -> BTreeMap<i64, Vec<Held>> {
        let mut all = self.lod.cache.clone();
        if let Some((a0, a1)) = self.lod.asked {
            all.retain(|&start, _| start < a0 || start >= a1);
        }
        all.extend(self.viewed_buckets());
        all
    }

    /// The lines of pixel-wide buckets `w` wide: a datum per bucket with
    /// rows, at its start, holding its figures.
    pub(super) fn pixel_lines(&self, w: i64) -> Vec<Line> {
        let mut by: HashMap<Key, Line> = HashMap::new();
        for (start, held) in self.held_buckets() {
            for h in held {
                let line = by.entry(h.line).or_insert_with(|| Line {
                    key: h.line,
                    title: h.title.clone(),
                    label: h.label.clone(),
                    measure: h.measure,
                    data: Vec::new(),
                });
                let x = start as f64;
                line.data.push(Datum {
                    key: made_key(("bucket", start)),
                    x,
                    end: x + w as f64,
                    value: Some(h.figures.last.map_or(Value::Null, Value::Number)),
                    figures: Some(h.figures),
                });
            }
        }
        let mut lines: Vec<Line> = by.into_values().collect();
        lines.sort_by(|a, b| a.title.cmp(&b.title));
        lines
    }

    /// Rows a logical column, over the window and over all that is held
    /// (the window and its overscan), if the chart can tell: the rows'
    /// count, and those in the window once read; the buckets' counts once
    /// the view holds them all.
    pub(super) fn density(&self) -> Option<f64> {
        let window = self.time.window?;
        let (lo, hi) = self.window_range(&window);
        let (rf, rt) = self.time.requested?;
        let columns = self.logical_columns();
        let span = (hi - lo).max(1.0);
        let range_columns = columns * (rt - rf).max(1.0) / span;
        let complete =
            self.read.keys.len() as u64 == self.read.count && self.missing_values().is_none();
        let (in_window, in_range) = match self.lod.mode {
            Mode::Rows => {
                let in_window = match complete {
                    true => {
                        let w = self.width();
                        (0..self.read.keys.len())
                            .filter_map(|r| self.values.get(r * w).cloned().flatten())
                            .filter_map(|v| self.time_of(&v))
                            .filter(|&x| x >= lo && x < hi)
                            .count() as f64
                    }
                    false => 0.0,
                };
                (in_window, self.read.count as f64)
            }
            Mode::Buckets(_) => {
                // Until the view holds every bucket the chart cannot tell,
                // and stays as it is: part of the hysteresis.
                if !complete || self.cols.keys.len() as u64 != self.cols.count {
                    return None;
                }
                let (mut in_window, mut in_range) = (0.0, 0.0);
                for (start, held) in self.held_buckets() {
                    let rows: u64 = (held.iter())
                        .filter(|h| h.measure == 0)
                        .map(|h| h.figures.count)
                        .sum();
                    in_range += rows as f64;
                    if (start as f64) >= lo && (start as f64) < hi {
                        in_window += rows as f64;
                    }
                }
                (in_window, in_range)
            }
        };
        Some((in_window / columns).max(in_range / range_columns))
    }

    /// At a frame boundary: the level of detail the spec and the density
    /// call for, switching to it if it differs.
    pub(super) fn choose_detail(&mut self) {
        let pinned = match &self.applied {
            ChartSpec::TimeSeries(ts) => ts.detail,
            _ => return,
        };
        if !self.detailed() {
            if self.lod.mode != Mode::Rows {
                self.switch_detail(Mode::Rows);
            }
            return;
        }
        let Some(window) = self.time.window else {
            return;
        };
        let (from, to) = self.plain_window_range(&window);
        // The plot's margin only grows while it buckets (`Lod::left`), so
        // its columns, and the width, settle.
        let w = self.width_for(to - from);
        let density = self.density();
        let mode = match (pinned, self.lod.mode, density) {
            (Detail::Rows, ..) => {
                self.lod.dense = density.is_some_and(|d| d > TO_BUCKETS);
                Mode::Rows
            }
            (Detail::Buckets, ..) => Mode::Buckets(w),
            (Detail::Auto, Mode::Rows, Some(d)) if d > TO_BUCKETS => Mode::Buckets(w),
            (Detail::Auto, Mode::Rows, _) => Mode::Rows,
            (Detail::Auto, Mode::Buckets(_), Some(d)) if d < TO_ROWS => Mode::Rows,
            (Detail::Auto, Mode::Buckets(_), _) => Mode::Buckets(w),
        };
        if mode != self.lod.mode {
            self.switch_detail(mode);
        }
    }

    /// Draws at `mode` from now on: drops what the view held, and asks for
    /// rows, or buckets.
    fn switch_detail(&mut self, mode: Mode) {
        let dense = self.lod.dense && mode == Mode::Rows;
        // From one width of bucket to another, the margin stays as wide.
        let left = match (self.lod.mode, mode) {
            (Mode::Buckets(_), Mode::Buckets(_)) => self.lod.left,
            _ => 0.0,
        };
        self.lod = Lod {
            mode,
            dense,
            left,
            ..Default::default()
        };
        self.raw = match mode {
            Mode::Rows => self.applied.raw_fields(),
            Mode::Buckets(_) => None,
        };
        self.read = Read::default();
        self.cols = Cols::default();
        self.values.clear();
        self.labels.clear();
        self.time.requested = None;
        self.want_range();
        self.request_view();
    }

    /// A pixel-wide bucket's figures for its tooltip, named.
    pub(super) fn figure_texts(&self, f: &Figures, m: usize) -> Vec<(String, String)> {
        let text = |v: Option<f64>| self.value_text(Some(&v.map_or(Value::Null, Value::Number)), m);
        vec![
            ("rows".to_owned(), f.count.to_string()),
            ("first".to_owned(), text(f.first)),
            ("last".to_owned(), text(f.last)),
            ("minimum".to_owned(), text(f.low)),
            ("maximum".to_owned(), text(f.high)),
        ]
    }

    /// The window a time series shows, as the Snapshot's resolution.
    pub(super) fn resolution(&self) -> crate::snapshot::Resolution {
        use crate::snapshot::Resolution;
        match (self.lod.mode, &self.applied) {
            (Mode::Buckets(w), _) => Resolution::Buckets {
                width_ms: w,
                pixel: true,
            },
            (Mode::Rows, ChartSpec::TimeSeries(ts)) if !ts.raw() => Resolution::Buckets {
                width_ms: (ts.bucket.as_ref())
                    .and_then(|b| b.params.first())
                    .and_then(|d| binnacle_format::interval::Step::parse(d))
                    .and_then(|s| s.span())
                    .unwrap_or(0),
                pixel: false,
            },
            (Mode::Rows, _) => Resolution::Rows {
                dense: self.lod.dense,
            },
        }
    }
}
