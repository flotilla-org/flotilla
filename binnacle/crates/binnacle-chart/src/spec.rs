//! The Chart Spec: what a chart shows, by channel, and the Grouping it
//! compiles to.

use binnacle_core::{
    AggregateValue, Bucket, FilterSpec, Grouping, Key, Level, SortColumn, SortSpec, ViewSpec,
};
use binnacle_format::Timestamp;
use binnacle_format::interval::Step;
use binnacle_format::palette::{Color, Level as PaintLevel, SERIES};

/// What a chart shows: its type and channels, each naming a base field of
/// the Table Source by Key. A chart stores no Grouping of its own; it
/// compiles one ([`ChartSpec::grouping`]) that whatever answers the Grid's
/// groupings answers.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ChartSpec {
    Bar(BarSpec),
    Stat(StatSpec),
    Gauge(GaugeSpec),
    TimeSeries(TimeSeriesSpec),
    Histogram(HistogramSpec),
    StateTimeline(StateTimelineSpec),
}

/// A `stat`: one aggregate over every row the filters keep, shown as its
/// value in Stable Text.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct StatSpec {
    pub value: AggregateValue,
    pub filter: FilterSpec,
    /// Colours chosen by label, ahead of every other colour rule.
    pub colors: Colors,
}

impl StatSpec {
    pub fn new(value: AggregateValue) -> Self {
        StatSpec {
            value,
            filter: FilterSpec::default(),
            colors: Colors::default(),
        }
    }

    /// Keeps only the rows `filter` keeps.
    pub fn filter(mut self, filter: FilterSpec) -> Self {
        self.filter = filter;
        self
    }
}

/// How a `gauge` chart draws each gauge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GaugeStyle {
    /// A half ring that fills from the left.
    #[default]
    Gauge,
    /// A horizontal bar that fills from the left, a line per gauge.
    Bar,
}

/// A `gauge` chart: a gauge per aggregate in `value`, and per value of the
/// `label` field if it has one (one gauge per row when the label names
/// each row), filled from `min` to `max`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct GaugeSpec {
    /// Never empty: a spec built with none counts.
    pub value: Vec<AggregateValue>,
    pub label: Option<Key>,
    /// The empty end; `None` is zero, or the least value if below.
    pub min: Option<f64>,
    /// The full end; `None` is 100 for a value in `%`, else a round
    /// number at or above the greatest value. A full end at or below the
    /// empty end is taken as one above it, so a spec with `min` over `max`
    /// still draws, every gauge full or empty.
    pub max: Option<f64>,
    pub style: GaugeStyle,
    pub filter: FilterSpec,
    /// Colours chosen by label, ahead of every other colour rule.
    pub colors: Colors,
}

impl GaugeSpec {
    pub fn new(value: Vec<AggregateValue>) -> Self {
        GaugeSpec {
            value: if value.is_empty() {
                vec![AggregateValue::count()]
            } else {
                value
            },
            label: None,
            min: None,
            max: None,
            style: GaugeStyle::Gauge,
            filter: FilterSpec::default(),
            colors: Colors::default(),
        }
    }

    /// A gauge per value of `label`.
    pub fn label(mut self, label: Key) -> Self {
        self.label = Some(label);
        self
    }

    /// The range the gauges fill over.
    pub fn range(mut self, min: Option<f64>, max: Option<f64>) -> Self {
        (self.min, self.max) = (min, max);
        self
    }

    pub fn style(mut self, style: GaugeStyle) -> Self {
        self.style = style;
        self
    }

    /// Keeps only the rows `filter` keeps.
    pub fn filter(mut self, filter: FilterSpec) -> Self {
        self.filter = filter;
        self
    }
}

impl From<StatSpec> for ChartSpec {
    fn from(stat: StatSpec) -> Self {
        ChartSpec::Stat(stat)
    }
}

impl From<GaugeSpec> for ChartSpec {
    fn from(gauge: GaugeSpec) -> Self {
        ChartSpec::Gauge(gauge)
    }
}

/// A `bar` chart: one band per value of the category field `x`, a bar in
/// it per aggregate of `y` and per value of `series`, side by side.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct BarSpec {
    pub x: Key,
    /// Never empty: a spec built with none counts.
    pub y: Vec<AggregateValue>,
    pub series: Option<Key>,
    /// The chart's own filter, ANDed with a linked view's: its Conditions,
    /// the quick filter unread. A value whose whole text is `bind.<name>`
    /// is a variable the host binds.
    pub filter: FilterSpec,
    /// Colours chosen by label, ahead of every other colour rule.
    pub colors: Colors,
}

impl BarSpec {
    /// A count of rows by `x`.
    pub fn new(x: Key) -> Self {
        BarSpec {
            x,
            y: vec![AggregateValue::count()],
            series: None,
            filter: FilterSpec::default(),
            colors: Colors::default(),
        }
    }

    /// The aggregates each band shows; none counts.
    pub fn y(mut self, y: Vec<AggregateValue>) -> Self {
        self.y = if y.is_empty() {
            vec![AggregateValue::count()]
        } else {
            y
        };
        self
    }

    /// Keeps only the rows `filter` keeps.
    pub fn filter(mut self, filter: FilterSpec) -> Self {
        self.filter = filter;
        self
    }

    /// Splits each band into a bar per value of `series`.
    pub fn series(mut self, series: Key) -> Self {
        self.series = Some(series);
        self
    }
}

impl From<BarSpec> for ChartSpec {
    fn from(bar: BarSpec) -> Self {
        ChartSpec::Bar(bar)
    }
}

/// What a measure shows where a bucket has no rows: the Grouping answers
/// only buckets with rows, and the chart fills the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fill {
    /// Zero, as a `count` or `sum` of no rows is.
    Zero,
    /// Nothing: the line breaks there.
    Gap,
    /// The bucket before's value.
    Previous,
}

/// One measure of a time series: a field plotted as it is, or an
/// aggregate of each bucket.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct YChannel {
    /// In a bucketed series, the aggregate each bucket shows. In a raw one
    /// (no bucket), `value.field` is plotted as each row has it and the
    /// aggregate is not read, so a count, which has no field, plots
    /// nothing raw.
    pub value: AggregateValue,
    /// What an empty bucket shows; `None` is zero for a `count` or `sum`,
    /// a gap otherwise.
    pub fill: Option<Fill>,
}

impl YChannel {
    pub fn new(value: AggregateValue) -> Self {
        YChannel { value, fill: None }
    }

    /// The field `field` as each row has it, its `average` in buckets.
    pub fn field(field: Key) -> Self {
        YChannel::new(AggregateValue::of(field, "average"))
    }

    pub fn fill(mut self, fill: Fill) -> Self {
        self.fill = Some(fill);
        self
    }

    /// What an empty bucket shows, `fill` or the aggregate's default.
    pub fn fills(&self) -> Fill {
        self.fill.unwrap_or(match self.value.aggregate.as_str() {
            "count" | "sum" => Fill::Zero,
            _ => Fill::Gap,
        })
    }
}

impl From<AggregateValue> for YChannel {
    fn from(value: AggregateValue) -> Self {
        YChannel::new(value)
    }
}

/// How a time series draws its measures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SeriesStyle {
    #[default]
    Line,
    /// A line filled down to its base.
    Area,
    Points,
    /// A bar per bucket or row, series side by side unless stacked.
    Bars,
}

/// The range of time a chart shows. The host supplies "now" each frame;
/// the chart reads no clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimeWindow {
    /// The last `duration` up to now, moving with the clock: live.
    Last(Step),
    /// From `from` to `to`, fixed.
    Range { from: Timestamp, to: Timestamp },
}

impl TimeWindow {
    /// The last `duration`, an ISO 8601 duration (`PT6H`, `P1D`), if it
    /// is one an `interval` bucket takes.
    pub fn last(duration: &str) -> Option<Self> {
        Step::parse(duration).map(TimeWindow::Last)
    }

    /// Whether the window moves with the clock.
    pub fn live(&self) -> bool {
        matches!(self, TimeWindow::Last(_))
    }
}

/// A `time-series`: measures over a time field `x`, raw (a point per row)
/// or bucketed by an `interval`, a line or bar per measure and per value
/// of `series`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct TimeSeriesSpec {
    pub x: Key,
    /// An `interval` bucket over `x` ([`Bucket::interval`]); `None` reads
    /// the rows raw.
    pub bucket: Option<Bucket>,
    /// Never empty: a spec built with none counts. The first value's unit
    /// takes the left value axis and the first other unit the right; a
    /// value in a third unit is not applied, whichever is the more common.
    pub y: Vec<YChannel>,
    pub series: Option<Key>,
    pub style: SeriesStyle,
    /// Each measure stacked on the ones before it, series by series.
    pub stack: bool,
    /// The default window; `None` shows every row.
    pub window: Option<TimeWindow>,
    /// Rows or pixel-wide buckets, for a raw series in a window.
    pub detail: Detail,
    pub filter: FilterSpec,
    /// Colours chosen by label, ahead of every other colour rule.
    pub colors: Colors,
}

/// Whether a raw time series draws its rows or pixel-wide buckets, the
/// level of detail. A series with a `bucket` of its own is bucketed by it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Detail {
    /// Rows while the window holds at most one a logical column, else
    /// buckets one device column wide, with hysteresis.
    #[default]
    Auto,
    /// Always rows, however dense: past the threshold the Snapshot says
    /// they are dense, and none are dropped.
    Rows,
    /// Always buckets, a smoothed overview.
    Buckets,
}

impl TimeSeriesSpec {
    /// The rows over time, counted per bucket of `bucket` if one is given.
    pub fn new(x: Key) -> Self {
        TimeSeriesSpec {
            x,
            bucket: None,
            y: vec![YChannel::new(AggregateValue::count())],
            series: None,
            style: SeriesStyle::Line,
            stack: false,
            window: None,
            detail: Detail::Auto,
            filter: FilterSpec::default(),
            colors: Colors::default(),
        }
    }

    pub fn bucket(mut self, bucket: Bucket) -> Self {
        self.bucket = Some(bucket);
        self
    }

    /// The measures; none counts.
    pub fn y(mut self, y: Vec<YChannel>) -> Self {
        self.y = if y.is_empty() {
            vec![YChannel::new(AggregateValue::count())]
        } else {
            y
        };
        self
    }

    pub fn series(mut self, series: Key) -> Self {
        self.series = Some(series);
        self
    }

    pub fn style(mut self, style: SeriesStyle) -> Self {
        self.style = style;
        self
    }

    pub fn stack(mut self, stack: bool) -> Self {
        self.stack = stack;
        self
    }

    pub fn window(mut self, window: TimeWindow) -> Self {
        self.window = Some(window);
        self
    }

    pub fn detail(mut self, detail: Detail) -> Self {
        self.detail = detail;
        self
    }

    pub fn filter(mut self, filter: FilterSpec) -> Self {
        self.filter = filter;
        self
    }

    /// Whether the series reads rows raw, a point per row.
    pub fn raw(&self) -> bool {
        self.bucket.is_none()
    }
}

impl From<TimeSeriesSpec> for ChartSpec {
    fn from(spec: TimeSeriesSpec) -> Self {
        ChartSpec::TimeSeries(spec)
    }
}

/// A `state-timeline`: each entity's runs of states over time, an entity
/// row each. `time` names the current run's start field, which inference
/// fills from the `since` role where the spec leaves it out (#489), and
/// `end`, when given, the field that ends the current run. Its source is
/// a current-state table, a row per entity: the band axis is its rows, read
/// through a Window, and its past runs come from recording each row's
/// changes and from a history source ([`History`](crate::History)).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct StateTimelineSpec {
    pub time: Option<Key>,
    pub row: Key,
    pub state: Key,
    pub end: Option<Key>,
    pub window: Option<TimeWindow>,
    pub filter: FilterSpec,
    /// Colours chosen by label, ahead of every other colour rule.
    pub colors: Colors,
}

impl StateTimelineSpec {
    /// A timeline of `state` for each `row`, its start left to inference.
    pub fn new(row: Key, state: Key) -> Self {
        StateTimelineSpec {
            time: None,
            row,
            state,
            end: None,
            window: None,
            filter: FilterSpec::default(),
            colors: Colors::default(),
        }
    }

    pub fn time(mut self, time: Key) -> Self {
        self.time = Some(time);
        self
    }

    pub fn end(mut self, end: Key) -> Self {
        self.end = Some(end);
        self
    }

    pub fn window(mut self, window: TimeWindow) -> Self {
        self.window = Some(window);
        self
    }

    pub fn filter(mut self, filter: FilterSpec) -> Self {
        self.filter = filter;
        self
    }
}

impl From<StateTimelineSpec> for ChartSpec {
    fn from(spec: StateTimelineSpec) -> Self {
        ChartSpec::StateTimeline(spec)
    }
}

/// How a histogram bins its numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bins {
    /// Bins `width` wide, from zero. A width that is not a positive,
    /// finite number bins as [`Bins::DEFAULT`] does.
    Width(f64),
    /// About `n` bins over the values' range, of a round width (`0` reads
    /// as one bin).
    Count(u32),
}

impl Bins {
    /// The bins a histogram takes when it names none, or none it can use.
    pub const DEFAULT: Bins = Bins::Count(10);

    /// These bins, or [`Bins::DEFAULT`] for a width no bin can have.
    pub fn usable(self) -> Bins {
        match self {
            Bins::Width(w) if !(w > 0.0 && w.is_finite()) => Bins::DEFAULT,
            bins => bins,
        }
    }
}

/// A `histogram`: how many rows' `value` fall in each bin, a bar per bin
/// and per value of `series`, with zeros across its range.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct HistogramSpec {
    pub value: Key,
    pub bins: Bins,
    pub series: Option<Key>,
    pub filter: FilterSpec,
    /// Colours chosen by label, ahead of every other colour rule.
    pub colors: Colors,
}

impl HistogramSpec {
    /// About ten bins of `value`.
    pub fn new(value: Key) -> Self {
        HistogramSpec {
            value,
            bins: Bins::Count(10),
            series: None,
            filter: FilterSpec::default(),
            colors: Colors::default(),
        }
    }

    pub fn bins(mut self, bins: Bins) -> Self {
        self.bins = bins;
        self
    }

    pub fn series(mut self, series: Key) -> Self {
        self.series = Some(series);
        self
    }

    pub fn filter(mut self, filter: FilterSpec) -> Self {
        self.filter = filter;
        self
    }
}

impl From<HistogramSpec> for ChartSpec {
    fn from(spec: HistogramSpec) -> Self {
        ChartSpec::Histogram(spec)
    }
}

/// The columns of a pivot: by `series` if any, then by value where there
/// are several (or no series). The values level is innermost, so column
/// `c` shows value `c % values`, as the chart reads it.
pub(crate) fn pivot_cols(series: Option<Key>, values: usize) -> Vec<Level> {
    let mut cols: Vec<Level> = series.map(Level::field).into_iter().collect();
    if values > 1 || cols.is_empty() {
        cols.push(Level::Values);
    }
    cols
}

impl ChartSpec {
    /// The Grouping the chart reads its marks from: a pivot with the
    /// category channel as the row level, so each band is one row, and the
    /// columns its bars, by `series` and then by value, the values level
    /// innermost. With neither, the values level alone makes the columns.
    /// A stat, and a gauge without a label, has no row level: its one row
    /// is the Grand Total.
    pub fn grouping(&self) -> Grouping {
        let pivot = |rows: Option<Key>, values: &[AggregateValue]| {
            let mut grouping = rows.map_or_else(Grouping::default, Grouping::rows_by);
            grouping.col_levels = vec![Level::Values];
            grouping.values = values.to_vec();
            grouping
        };
        match self {
            ChartSpec::Stat(stat) => pivot(None, std::slice::from_ref(&stat.value)),
            ChartSpec::Gauge(gauge) => pivot(gauge.label, &gauge.value),
            ChartSpec::Bar(bar) => {
                let mut grouping = Grouping::rows_by(bar.x);
                grouping.col_levels = pivot_cols(bar.series, bar.y.len());
                grouping.values = bar.y.clone();
                grouping
            }
            ChartSpec::TimeSeries(ts) => {
                let values: Vec<AggregateValue> = ts.y.iter().map(|y| y.value.clone()).collect();
                let mut grouping = Grouping::default();
                grouping.row_levels = vec![match &ts.bucket {
                    Some(bucket) => Level::bucketed(ts.x, bucket.clone()),
                    None => Level::field(ts.x),
                }];
                grouping.col_levels = pivot_cols(ts.series, values.len());
                grouping.values = values;
                grouping
            }
            ChartSpec::Histogram(h) => {
                let mut grouping = Grouping::default();
                grouping.col_levels = pivot_cols(h.series, 1);
                grouping.values = vec![AggregateValue::count()];
                if let Bins::Width(width) = h.bins.usable() {
                    grouping.row_levels =
                        vec![Level::bucketed(h.value, Bucket::width(width, None))];
                }
                grouping
            }
            // Its rows are its entities, read raw (#488).
            ChartSpec::StateTimeline(_) => Grouping::default(),
        }
    }

    /// The Grouping a histogram of `width`-wide bins reads.
    pub(crate) fn binned(&self, width: f64) -> Grouping {
        let mut grouping = self.grouping();
        if let ChartSpec::Histogram(h) = self {
            grouping.row_levels = vec![Level::bucketed(h.value, Bucket::width(width, None))];
        }
        grouping
    }

    /// Whether the chart's marks lie on a continuous axis: a time series's
    /// time, a histogram's numbers.
    pub fn continuous(&self) -> bool {
        matches!(self, ChartSpec::TimeSeries(_) | ChartSpec::Histogram(_))
    }

    /// The base fields a raw time series reads from each row, in order: its
    /// time, its measures' fields, then its series. A state timeline reads
    /// its row, state, start and end fields, the last two where it has
    /// them.
    pub fn raw_fields(&self) -> Option<Vec<Key>> {
        if let ChartSpec::StateTimeline(st) = self {
            let mut fields = vec![st.row, st.state];
            fields.extend(st.time);
            fields.extend(st.end);
            return Some(fields);
        }
        let ChartSpec::TimeSeries(ts) = self else {
            return None;
        };
        if !ts.raw() {
            return None;
        }
        let mut fields = vec![ts.x];
        fields.extend(ts.y.iter().filter_map(|y| y.value.field));
        fields.extend(ts.series);
        Some(fields)
    }

    /// The colours the spec chooses by label (its `colors` option).
    pub fn colors(&self) -> &Colors {
        match self {
            ChartSpec::Bar(s) => &s.colors,
            ChartSpec::Stat(s) => &s.colors,
            ChartSpec::Gauge(s) => &s.colors,
            ChartSpec::TimeSeries(s) => &s.colors,
            ChartSpec::Histogram(s) => &s.colors,
            ChartSpec::StateTimeline(s) => &s.colors,
        }
    }

    /// The spec with its `colors` option set.
    pub fn with_colors(mut self, colors: Colors) -> Self {
        match &mut self {
            ChartSpec::Bar(s) => s.colors = colors,
            ChartSpec::Stat(s) => s.colors = colors,
            ChartSpec::Gauge(s) => s.colors = colors,
            ChartSpec::TimeSeries(s) => s.colors = colors,
            ChartSpec::Histogram(s) => s.colors = colors,
            ChartSpec::StateTimeline(s) => s.colors = colors,
        }
        self
    }

    /// The window of time the spec shows by default, where it has one.
    pub fn window(&self) -> Option<TimeWindow> {
        match self {
            ChartSpec::TimeSeries(ts) => ts.window,
            ChartSpec::StateTimeline(st) => st.window,
            _ => None,
        }
    }

    /// The chart's own filter, variables unbound.
    pub fn own_filter(&self) -> &FilterSpec {
        match self {
            ChartSpec::Bar(bar) => &bar.filter,
            ChartSpec::Stat(stat) => &stat.filter,
            ChartSpec::Gauge(gauge) => &gauge.filter,
            ChartSpec::TimeSeries(ts) => &ts.filter,
            ChartSpec::Histogram(h) => &h.filter,
            ChartSpec::StateTimeline(st) => &st.filter,
        }
    }

    /// The series field, if the chart has one.
    pub fn series(&self) -> Option<Key> {
        match self {
            ChartSpec::Bar(bar) => bar.series,
            ChartSpec::TimeSeries(ts) => ts.series,
            ChartSpec::Histogram(h) => h.series,
            _ => None,
        }
    }

    /// The View Spec the chart asks its Table Source for with no filter:
    /// its Grouping, nothing filtered or sorted.
    /// A raw time series asks for its rows ungrouped, sorted by time.
    pub fn view_spec(&self) -> ViewSpec {
        // A state timeline's rows are its entities, in order.
        if let ChartSpec::StateTimeline(st) = self {
            let sort = SortSpec::new(vec![SortColumn::ascending(st.row)]);
            return ViewSpec::default().with_sort(binnacle_core::Axis::Rows, sort);
        }
        if let (ChartSpec::TimeSeries(ts), true) = (self, self.raw_fields().is_some()) {
            let sort = SortSpec::new(vec![SortColumn::ascending(ts.x)]);
            return ViewSpec::default().with_sort(binnacle_core::Axis::Rows, sort);
        }
        ViewSpec {
            grouping: Some(self.grouping()),
            ..ViewSpec::default()
        }
    }

    /// The aggregates each band shows, in column order.
    pub fn values(&self) -> std::borrow::Cow<'_, [AggregateValue]> {
        use std::borrow::Cow;
        match self {
            ChartSpec::TimeSeries(ts) => Cow::Owned(ts.y.iter().map(|y| y.value.clone()).collect()),
            ChartSpec::Histogram(_) => Cow::Owned(vec![AggregateValue::count()]),
            ChartSpec::Bar(bar) => Cow::Borrowed(&bar.y),
            ChartSpec::Stat(stat) => Cow::Borrowed(std::slice::from_ref(&stat.value)),
            ChartSpec::Gauge(gauge) => Cow::Borrowed(&gauge.value),
            ChartSpec::StateTimeline(_) => Cow::Borrowed(&[]),
        }
    }

    /// The field each band is a value of: a bar chart's category, a
    /// gauge chart's label; `None` where the one band is the Grand Total.
    pub fn category(&self) -> Option<Key> {
        match self {
            ChartSpec::Bar(bar) => Some(bar.x),
            ChartSpec::Stat(_) => None,
            ChartSpec::Gauge(gauge) => gauge.label,
            ChartSpec::TimeSeries(ts) => Some(ts.x),
            ChartSpec::Histogram(h) => Some(h.value),
            ChartSpec::StateTimeline(st) => Some(st.row),
        }
    }
}

/// What the spec's `colors` option paints a label: a colour of its own,
/// a level's colour, or a palette colour by index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ColorChoice {
    Color(Color),
    Level(PaintLevel),
    Palette(u8),
}

/// A `colors` entry that does not read: the spec does not parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorError(pub String);

impl std::fmt::Display for ColorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not a colour: {}", self.0)
    }
}

impl std::error::Error for ColorError {}

impl ColorChoice {
    /// `#rrggbb` (both themes) or a level's name: `ok`, `warn`,
    /// `critical` or `neutral`.
    pub fn parse(text: &str) -> Result<ColorChoice, ColorError> {
        (Color::parse(text).map(ColorChoice::Color))
            .or_else(|| PaintLevel::from_name(text).map(ColorChoice::Level))
            .ok_or_else(|| ColorError(text.to_owned()))
    }

    /// A light and a dark `#rrggbb`.
    pub fn pair(light: &str, dark: &str) -> Result<ColorChoice, ColorError> {
        Color::pair(light, dark)
            .map(ColorChoice::Color)
            .ok_or_else(|| ColorError(format!("{{light: {light}, dark: {dark}}}")))
    }

    /// The default palette's colour `index`, 0 to 5.
    pub fn palette(index: u64) -> Result<ColorChoice, ColorError> {
        (u8::try_from(index).ok())
            .filter(|&i| usize::from(i) < SERIES.len())
            .map(ColorChoice::Palette)
            .ok_or_else(|| ColorError(index.to_string()))
    }
}

/// The spec's `colors` option: colours chosen by a series', category's or
/// state's label, its Stable Text as the legend shows it (Keys do not
/// outlive a session). A label no mark has is kept and ignored.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Colors {
    entries: Vec<(String, ColorChoice)>,
}

impl Colors {
    /// With `label` painted `choice`, replacing any choice it had.
    pub fn with(mut self, label: impl Into<String>, choice: ColorChoice) -> Self {
        let label = label.into();
        self.entries.retain(|(l, _)| *l != label);
        self.entries.push((label, choice));
        self
    }

    /// The choice for `label`, if the option makes one.
    pub fn get(&self, label: &str) -> Option<ColorChoice> {
        (self.entries.iter())
            .find(|(l, _)| l == label)
            .map(|&(_, c)| c)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Its entries, in the order they were made.
    pub fn iter(&self) -> impl Iterator<Item = (&str, ColorChoice)> {
        self.entries.iter().map(|(l, c)| (l.as_str(), *c))
    }
}
