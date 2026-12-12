//! The Chart Spec: what a chart shows, by channel, and the Grouping it
//! compiles to.

use binnacle_core::{AggregateValue, FilterSpec, Grouping, Key, Level, ViewSpec};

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
}

/// A `stat`: one aggregate over every row the filters keep, shown as its
/// value in Stable Text.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct StatSpec {
    pub value: AggregateValue,
    pub filter: FilterSpec,
}

impl StatSpec {
    pub fn new(value: AggregateValue) -> Self {
        StatSpec {
            value,
            filter: FilterSpec::default(),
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
}

impl BarSpec {
    /// A count of rows by `x`.
    pub fn new(x: Key) -> Self {
        BarSpec {
            x,
            y: vec![AggregateValue::count()],
            series: None,
            filter: FilterSpec::default(),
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
                let mut cols: Vec<Level> = bar.series.map(Level::field).into_iter().collect();
                if bar.y.len() > 1 || cols.is_empty() {
                    cols.push(Level::Values);
                }
                let mut grouping = Grouping::rows_by(bar.x);
                grouping.col_levels = cols;
                grouping.values = bar.y.clone();
                grouping
            }
        }
    }

    /// The chart's own filter, variables unbound.
    pub fn own_filter(&self) -> &FilterSpec {
        match self {
            ChartSpec::Bar(bar) => &bar.filter,
            ChartSpec::Stat(stat) => &stat.filter,
            ChartSpec::Gauge(gauge) => &gauge.filter,
        }
    }

    /// The series field, if the chart has one.
    pub fn series(&self) -> Option<Key> {
        match self {
            ChartSpec::Bar(bar) => bar.series,
            _ => None,
        }
    }

    /// The View Spec the chart asks its Table Source for with no filter:
    /// its Grouping, nothing filtered or sorted.
    pub fn view_spec(&self) -> ViewSpec {
        ViewSpec {
            grouping: Some(self.grouping()),
            ..ViewSpec::default()
        }
    }

    /// The aggregates each band shows, in column order.
    pub fn values(&self) -> &[AggregateValue] {
        match self {
            ChartSpec::Bar(bar) => &bar.y,
            ChartSpec::Stat(stat) => std::slice::from_ref(&stat.value),
            ChartSpec::Gauge(gauge) => &gauge.value,
        }
    }

    /// The field each band is a value of: a bar chart's category, a
    /// gauge chart's label; `None` where the one band is the Grand Total.
    pub fn category(&self) -> Option<Key> {
        match self {
            ChartSpec::Bar(bar) => Some(bar.x),
            ChartSpec::Stat(_) => None,
            ChartSpec::Gauge(gauge) => gauge.label,
        }
    }
}
