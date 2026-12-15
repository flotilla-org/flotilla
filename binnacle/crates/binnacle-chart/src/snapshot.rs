//! What a host draws each frame.

use binnacle_core::{Generation, Key, Rect, StripItem, Thumb};

use binnacle_format::Timestamp;
use binnacle_format::palette::{Color, Level, SERIES};

use crate::infer::Missing;
use crate::spec::SeriesStyle;
use crate::text::TextStyle;

/// A mark's paint: semantic, an index or level the host's theme maps to a
/// colour, unless a schema or the spec declares the colour itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Paint {
    /// The `n`th series' colour, kept while the chart is open.
    Series(u32),
    /// The `n`th category's colour.
    Category(u32),
    /// A semantic level's colour: a threshold's step, a category's level.
    Level(Level),
    /// A declared colour (a category's `color`, a `color`-role field's
    /// value, or the spec's `colors`): the `n`th of the Snapshot's
    /// `colors`, drawn as it is.
    Declared(u32),
}

impl Paint {
    /// The second channel its colour comes with: past the palette's six,
    /// series and categories cycle through its colours again, dashed or
    /// hatched. Levels and declared colours are solid.
    pub fn variant(self) -> Variant {
        match self {
            Paint::Series(n) | Paint::Category(n) => match (n as usize / SERIES.len()) % 3 {
                0 => Variant::Solid,
                1 => Variant::Second,
                _ => Variant::Third,
            },
            _ => Variant::Solid,
        }
    }
}

/// A mark's second channel beside its colour, for more series than the
/// palette has colours: a line's dash (see [`LineMark::dash`]) and a
/// fill's hatch, which the host's theme draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Variant {
    /// The first six: plain.
    #[default]
    Solid,
    /// The next six: long dashes, or a hatch one way.
    Second,
    /// The six after: short dashes, or a hatch both ways.
    Third,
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
    pub variant: Variant,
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

/// One run of a state timeline, or a bucket of several: its rect in host
/// units, snapped to the host's resolution, on its entity's band. `key` is
/// the entity's row Key, `start` and `end` the run's times (`end` `None`
/// for a run still going, drawn to now). Where an entity's runs are more
/// than one a logical column, each device column shows its last state and
/// a column the state changed in is mixed: `changes` counts the changes in
/// the mark, which the host draws `neutral` and hatched (`░` in a
/// terminal). A run has none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunMark {
    pub rect: Rect,
    pub key: Key,
    pub start: Timestamp,
    pub end: Option<Timestamp>,
    pub paint: Paint,
    pub variant: Variant,
    pub changes: u32,
    pub flags: MarkFlags,
}

impl RunMark {
    /// Whether the mark is a bucket the state changed in.
    pub fn mixed(&self) -> bool {
        self.changes > 0
    }

    /// The mark's identity: its entity's row Key, and a Key of the
    /// chart's own making for its start (bit 62 set).
    pub fn id(&self) -> MarkId {
        MarkId {
            key: self.key,
            series: run_key(self.start),
        }
    }
}

/// The series Key a run's [`MarkId`] holds: its start, made a Key of the
/// chart's own (bit 62 set).
pub(crate) fn run_key(start: Timestamp) -> Key {
    let ms = start.unix_millis() as u64;
    Key((1 << 62) | (ms & ((1 << 62) - 1)))
}

/// One point of a time series: where it is in host units, snapped to the
/// host's resolution, and `base`, the y its area or stack starts from. Its
/// Key is its row's in a raw series, its bucket's in a bucketed one; a
/// bucket the chart filled has a Key of its own making, with bit 62 set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointMark {
    pub x: f32,
    pub y: f32,
    pub base: f32,
    pub key: Key,
    pub series: Key,
    pub value: Option<f64>,
    pub paint: Paint,
    pub flags: MarkFlags,
    /// The line breaks before this point: a null, an empty bucket, or a
    /// spacing well past the usual.
    pub gap: bool,
    /// A pixel-wide bucket's extent, which a line draws through: from the
    /// point before to `first`, then down its column from `high` to `low`,
    /// ending at `y`, its last. `None` for a row or a coarser bucket.
    pub extent: Option<Extent>,
}

/// Where a pixel-wide bucket's first, least and greatest values lie down
/// the plot; its last is its point's `y`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extent {
    pub first: f32,
    pub low: f32,
    pub high: f32,
}

impl PointMark {
    pub fn id(&self) -> MarkId {
        MarkId {
            key: self.key,
            series: self.series,
        }
    }
}

/// One series of a time series drawn as `style`: its points are
/// `points[start..end]` of the Snapshot, in order along x.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineMark {
    pub series: Key,
    pub paint: Paint,
    pub variant: Variant,
    pub start: usize,
    pub end: usize,
    pub style: SeriesStyle,
    /// The stroke's width in host units: [`LINE_WIDTH`], or
    /// [`BUSY_LINE_WIDTH`] past [`BUSY_LINES`] lines.
    pub width: f32,
    /// Its dash and gap lengths in host units, for a variant past the
    /// first six: each dash at least twice the stroke's width. `None` is
    /// solid.
    pub dash: Option<[f32; 2]>,
}

/// A line's stroke width, in host units.
pub const LINE_WIDTH: f32 = 1.5;

/// The stroke width past [`BUSY_LINES`] line series, so each stays clear.
pub const BUSY_LINE_WIDTH: f32 = 2.0;

/// The most line series drawn at [`LINE_WIDTH`].
pub const BUSY_LINES: usize = 4;

/// The dash and gap of `variant` for a stroke `width` wide: `[6, 3]` and
/// `[2, 2]`, each dash stretched to twice the stroke's width at least.
pub fn dash_of(variant: Variant, width: f32) -> Option<[f32; 2]> {
    let [dash, gap] = match variant {
        Variant::Solid => return None,
        Variant::Second => [6.0, 3.0],
        Variant::Third => [2.0, 2.0],
    };
    Some([f32::max(dash, 2.0 * width), gap])
}

/// The range of time a chart shows, and whether it moves with the clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    pub from: Timestamp,
    pub to: Timestamp,
    pub live: bool,
    /// Zoomed, panned or paused away from the chart's window: `0` (or a
    /// Live control) returns.
    pub paused: bool,
    /// Rows or buckets, which hosts show quietly.
    pub resolution: Resolution,
}

/// The level of detail a time series draws at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// A mark per row; `dense` where a spec pinned to rows holds more than
    /// one a logical column.
    Rows { dense: bool },
    /// A mark per bucket this many milliseconds wide (a month counted as 31
    /// days); `pixel` where it is one device column wide (M4).
    Buckets { width_ms: i64, pixel: bool },
}

/// One gauge drawn as a ring sector: from angle `start` (radians from the
/// positive x axis, counter-clockwise, with y down the surface) it sweeps
/// `sweep` clockwise; the first `fraction` of it is filled in its paint and
/// the rest is the track. `radius` is the outer radius across and down in
/// host units, which differ where the unit is not square (a terminal cell
/// is about twice as tall as wide), and `inner` the inner edge as a share
/// of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcMark {
    pub centre: (f32, f32),
    pub radius: (f32, f32),
    pub inner: f32,
    pub start: f32,
    pub sweep: f32,
    pub fraction: f32,
    pub key: Key,
    pub series: Key,
    pub value: Option<f64>,
    pub paint: Paint,
    pub variant: Variant,
    pub flags: MarkFlags,
}

impl ArcMark {
    pub fn id(&self) -> MarkId {
        MarkId {
            key: self.key,
            series: self.series,
        }
    }

    /// The rect the whole sector lies in.
    pub fn bounds(&self) -> Rect {
        let (rx, ry) = self.radius;
        Rect {
            x: self.centre.0 - rx,
            y: self.centre.1 - ry,
            width: 2.0 * rx,
            height: ry,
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
    /// A pixel-wide bucket's figures, each named and as Stable Text: its
    /// rows, first, last, minimum and maximum. Empty for any other mark.
    pub figures: Vec<(String, String)>,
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
    pub variant: Variant,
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
    /// A state timeline's runs, band by band down the plot, each band's in
    /// order along x.
    pub runs: &'a [RunMark],
    /// A time series's points, grouped by series in drawn order, and its
    /// series' lines over them.
    pub points: &'a [PointMark],
    pub lines: &'a [LineMark],
    /// The time a time series shows.
    pub shown: Option<Shown>,
    pub texts: &'a [TextPlacement],
    pub legend: &'a [LegendEntry],
    /// The colours `Paint::Declared` indexes, kept while the chart is
    /// open.
    pub colors: &'a [Color],
    /// A gauge chart's half rings.
    pub arcs: &'a [ArcMark],
    /// A bar gauge's tracks, parallel to `bars` (its fills).
    pub tracks: &'a [Rect],
    /// The band axis's Strip: the bands in view, their Positions, Keys,
    /// offsets from the plot's start and sizes.
    pub bands: &'a [StripItem],
    /// The band axis's scroll state.
    pub thumb: Thumb,
    /// Where to draw the band axis's scrollbar, along the bands, when they
    /// outgrow the plot and scroll; the thumb is `thumb` within it.
    pub scrollbar: Option<Rect>,
    /// Whether the bands run down the plot (a bar gauge's lines) rather
    /// than across it.
    pub vertical: bool,
    pub tooltip: Option<&'a Tooltip>,
    pub summary: &'a ChartSummary,
    /// The unbound variables of the chart's filter, by name: while any is
    /// unbound the chart is unavailable and draws no marks.
    pub unbound: &'a [String],
    /// The channels the chart cannot draw, each with its field and why:
    /// while any is listed the chart is unavailable and draws no marks.
    pub unavailable: &'a [Missing],
    /// The channels the chart draws without: optional ones the source
    /// cannot give, and measures in a third unit.
    pub not_applied: &'a [Missing],
}
