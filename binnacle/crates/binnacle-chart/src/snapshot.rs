//! What a host draws each frame.

use binnacle_core::{Generation, Key, Rect};

use crate::text::TextStyle;

/// A mark's semantic paint: an index the host's theme maps to a colour,
/// never a colour itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Paint {
    /// The `n`th series' colour, kept while the chart is open.
    Series(u32),
    /// The `n`th category's colour.
    Category(u32),
}

/// Which mark: the Key of the Summary Item it shows (its band's row) and
/// of its series (its column). Focus, hover and slices hold marks by these
/// Keys, so they follow a mark through updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MarkId {
    pub key: Key,
    pub series: Key,
}

/// How a mark is drawn beyond its paint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct MarkFlags {
    pub hovered: bool,
    pub picked: bool,
    pub focused: bool,
    /// Its value has not come yet.
    pub pending: bool,
}

/// One bar: its rect in host units, snapped to the host's resolution,
/// the Key of the Summary Item it shows (its band's row) and of its
/// series (its column), the value it plots, its paint and its flags.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarMark {
    pub rect: Rect,
    pub key: Key,
    pub series: Key,
    /// `None` while pending, or for a value that is not a number.
    pub value: Option<f64>,
    pub paint: Paint,
    pub flags: MarkFlags,
}

impl BarMark {
    pub fn id(&self) -> MarkId {
        MarkId {
            key: self.key,
            series: self.series,
        }
    }
}

/// One row of a tooltip: the mark's paint, the field title (its series, or
/// its value's title) and its value as Stable Text.
#[derive(Clone, Debug, PartialEq)]
pub struct TooltipRow {
    pub paint: Paint,
    pub title: String,
    pub value: String,
}

/// The tooltip for the hovered mark, else the focused one: the same model
/// for every host. `anchor` is the middle of the mark's top edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Tooltip {
    pub mark: MarkId,
    pub anchor: (f32, f32),
    /// The mark's category, as Stable Text.
    pub title: String,
    pub rows: Vec<TooltipRow>,
}

/// One series of the accessible data summary: its title, paint, and each
/// band's category and value, as Stable Text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SummarySeries {
    pub title: String,
    pub paint: Option<Paint>,
    pub values: Vec<(String, String)>,
}

/// The chart's data as text for assistive tech: every series with the
/// values of the bands the chart holds (its Window).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartSummary {
    pub series: Vec<SummarySeries>,
}

/// A text to draw: its top-left corner, its measured width and style.
/// Ticks are Stable Text.
#[derive(Clone, Debug, PartialEq)]
pub struct TextPlacement {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub style: TextStyle,
}

/// A legend entry's swatch, drawn in its paint; its label is among the
/// texts, in [`TextStyle::Legend`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LegendEntry {
    pub swatch: Rect,
    pub paint: Paint,
}

/// What changed since the last Snapshot: `layout` (size, plot area, ticks
/// or legend), `marks` (mark data) or `overlay` (flags only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChartDamage {
    pub layout: bool,
    pub marks: bool,
    pub overlay: bool,
}

impl ChartDamage {
    pub const NONE: ChartDamage = ChartDamage {
        layout: false,
        marks: false,
        overlay: false,
    };
    pub const ALL: ChartDamage = ChartDamage {
        layout: true,
        marks: true,
        overlay: true,
    };

    pub fn any(self) -> bool {
        self.layout || self.marks || self.overlay
    }
}

/// The Chart's per-frame, read-only description of what to draw, borrowed
/// from its buffers until the next call that changes it.
#[derive(Clone, Copy, Debug)]
pub struct ChartSnapshot<'a> {
    pub generation: Generation,
    pub damage: ChartDamage,
    pub width: f32,
    pub height: f32,
    /// Where the marks draw; ticks and the legend sit outside it.
    pub plot: Rect,
    pub bars: &'a [BarMark],
    pub texts: &'a [TextPlacement],
    pub legend: &'a [LegendEntry],
    pub tooltip: Option<&'a Tooltip>,
    pub summary: &'a ChartSummary,
    /// The unbound variables of the chart's filter, by name: while any is
    /// unbound the chart is unavailable and draws no marks.
    pub unbound: &'a [String],
}
