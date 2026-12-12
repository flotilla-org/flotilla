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
    pub fn grouping(&self) -> Grouping {
        match self {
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
        }
    }

    /// The series field, if the chart has one.
    pub fn series(&self) -> Option<Key> {
        match self {
            ChartSpec::Bar(bar) => bar.series,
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
        }
    }

    /// The category field.
    pub fn category(&self) -> Key {
        match self {
            ChartSpec::Bar(bar) => bar.x,
        }
    }
}
