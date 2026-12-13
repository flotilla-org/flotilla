//! binnacle-chart: the Chart, a toolkit-agnostic chart view controller beside
//! the Grid.
//!
//! Like the Grid it is sans-IO and reads no data itself. Opened with a
//! [`ChartSpec`], it asks for the Grouping the spec compiles to; the host's
//! Table Source answers with Change Notices, then fills the Windows each
//! frame asks for with Keys, labels and values. The Chart hands back a
//! [`ChartSnapshot`] of marks in the host's units at its resolution, ticks as
//! Stable Text, and semantic paint the host's theme colours.

mod chart;
mod filter;
mod scale;
mod snapshot;
mod spec;
mod text;

pub use chart::{
    Chart, ChartEffect, ChartField, ChartRequests, EMPTY_LABEL, MAX_SERIES, NULL_LABEL, Surface,
};
pub use filter::BIND_PREFIX;
pub use snapshot::{
    ArcMark, BarMark, ChartDamage, ChartSnapshot, ChartSummary, Extent, LegendEntry, LineMark,
    MarkFlags, MarkId, Paint, PointMark, Resolution, Shown, SummarySeries, TextPlacement, Tooltip,
    TooltipRow,
};
pub use spec::{
    BarSpec, Bins, ChartSpec, Detail, Fill, GaugeSpec, GaugeStyle, HistogramSpec, SeriesStyle,
    StatSpec, TimeSeriesSpec, TimeWindow, YChannel,
};
pub use text::{TextMeasure, TextStyle};
