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
mod scale;
mod snapshot;
mod spec;
mod text;

pub use chart::{
    Chart, ChartEffect, ChartField, ChartRequests, EMPTY_LABEL, MAX_SERIES, NULL_LABEL, Surface,
};
pub use snapshot::{
    BarMark, ChartDamage, ChartSnapshot, LegendEntry, MarkFlags, Paint, TextPlacement,
};
pub use spec::{BarSpec, ChartSpec};
pub use text::{TextMeasure, TextStyle};
