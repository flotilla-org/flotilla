//! The Chart: geometry, scales and marks for one chart, holding values only
//! for the Window of bands it shows.

mod colors;
mod detail;
mod gauge;
mod interact;
mod runs;
mod series;
mod time;
mod timeline;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ops::Range;

use binnacle_core::{
    AggregateValue, Axis, AxisConfig, AxisState, ChangeNotice, Condition, DrillDown, Generation,
    Key, Level, Position, Rect, Value as Listed, ViewSpec,
};
use binnacle_format::facts::FieldFacts;
use binnacle_format::palette::Color;
use binnacle_format::units::unit_factor;
use binnacle_format::{
    FixedOffset, FormatContext, FormatOptions, Role, Timestamp, Value, Zone, format_stable,
};

use crate::infer::{ChartSchema, GroupingSupport, Missing, assign_axes, check, fill, measure_unit};
use crate::scale::Scale;
use crate::snapshot::{
    ArcMark, BarMark, ChartDamage, ChartSnapshot, ChartSummary, LegendEntry, LineMark, MarkFlags,
    MarkId, Paint, PointMark, RunMark, Shown, TextPlacement, Tooltip,
};
use crate::spec::{ChartSpec, TimeWindow};
use crate::text::{Measurer, TextMeasure, TextStyle};
pub use colors::ASSIGNED_LABELS;
use interact::Focus;
use series::{Time, at_ms};
use time::MarkFocus;
pub use timeline::{HISTORY_ROWS, History};

/// The most columns (bars per band) a chart reads.
pub const MAX_SERIES: u64 = 64;

/// The label of a null group and of an empty one.
pub const NULL_LABEL: &str = "(null)";
pub const EMPTY_LABEL: &str = "(empty)";

/// The share of a band its bars fill, centred.
const BAR_SHARE: f32 = 0.8;

/// A request the Chart emits for its host or Table Source to act on.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ChartEffect {
    /// Present the table as this View Spec says (the chart's Grouping), and
    /// send the Change Notices that follow.
    ViewRequested(Box<ViewSpec>),
    /// Measure these texts, each in its style, and answer with
    /// [`Chart::measured`].
    MeasureText(Vec<(String, TextStyle)>),
    /// Where is the band with this Key now? The focused band left the
    /// Window; answer with [`Chart::located`].
    Locate(Key),
    /// The chart changed the source's row picks: the host pushes them to
    /// every view of the source with `set_picks`.
    PicksChanged(Vec<Key>),
    /// The chart's slice selection changed.
    SlicesChanged(Vec<MarkId>),
    /// An aggregated mark was activated: the rows it aggregates, as a
    /// Summary Item's cell drills down.
    Activated { mark: MarkId, drill_down: DrillDown },
    /// The user zoomed, panned, paused or returned live: the window the
    /// chart now shows (`None`, every row).
    WindowChanged(Option<TimeWindow>),
    /// `x` on a raw mark: the host opens its row menu (the Row Actions) on
    /// that row, as the Grid's does.
    RowMenuRequested { row: Key },
    /// A state timeline's history source ([`Chart::set_history`]), once
    /// on open: present it as this View Spec says (its rows of changes in
    /// the window, in order of time) and send its Change Notices to
    /// [`Chart::history_notice`].
    HistoryRequested(Box<ViewSpec>),
}

/// The Windows [`Chart::begin_frame`] asks the host to fill: `rows` the
/// bands' Positions, `cols` the bars' (series and values) Positions, and
/// `history` the history source's rows, whose values go to
/// [`Chart::set_history_values`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartRequests {
    pub rows: Option<Range<Position>>,
    pub cols: Option<Range<Position>>,
    pub history: Option<Range<Position>>,
}

impl ChartRequests {
    pub fn is_empty(&self) -> bool {
        self.rows.is_none() && self.cols.is_none() && self.history.is_none()
    }
}

/// How a field's values are titled and written, and what its schema says
/// about its data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartField {
    pub title: String,
    /// A UCUM code.
    pub unit: Option<String>,
    pub role: Role,
    pub options: FormatOptions,
    pub facts: FieldFacts,
}

impl ChartField {
    pub fn new(title: impl Into<String>) -> Self {
        ChartField {
            title: title.into(),
            ..ChartField::default()
        }
    }
}

/// The host's drawing surface: its size in its unit and how many dots it
/// draws per unit on each axis (a terminal's eighth blocks are 1 by 8).
/// A size that is not finite and positive counts as zero, and dots below
/// one a unit count as one: marks never land finer than the unit.
///
/// The dots across are the device's columns. Level of detail counts in
/// logical columns, which are the dots unless `logical_x` says how many
/// a unit holds: a terminal's dot columns are both, while a web host's
/// CSS pixels are logical and its device pixels the dots.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    pub width: f32,
    pub height: f32,
    pub dots_x: f32,
    pub dots_y: f32,
    pub logical_x: Option<f32>,
}

impl Surface {
    pub fn new(width: f32, height: f32) -> Self {
        Surface {
            width,
            height,
            dots_x: 1.0,
            dots_y: 1.0,
            logical_x: None,
        }
    }

    /// How many logical columns a unit holds, where they are not its dots.
    pub fn logical(self, x: f32) -> Self {
        Surface {
            logical_x: Some(x),
            ..self
        }
    }

    /// Logical columns a unit: `logical_x`, else the dots, at most them.
    pub fn logical_per_unit(&self) -> f32 {
        let dots = self.dots_x.max(1.0);
        match self.logical_x {
            Some(x) if x.is_finite() && x > 0.0 => x.min(dots),
            _ => dots,
        }
    }

    pub fn dots(self, x: f32, y: f32) -> Self {
        Surface {
            dots_x: x,
            dots_y: y,
            ..self
        }
    }

    fn valid(self) -> Surface {
        let pos = |v: f32| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        let dots = |v: f32| if v.is_finite() && v >= 1.0 { v } else { 1.0 };
        Surface {
            width: pos(self.width),
            height: pos(self.height),
            dots_x: dots(self.dots_x),
            dots_y: dots(self.dots_y),
            logical_x: self.logical_x,
        }
    }
}

/// The columns: few, so read whole.
#[derive(Default)]
struct Cols {
    count: u64,
    keys: Vec<Key>,
    labels: Vec<Option<Value>>,
}

/// Where things go this frame.
#[derive(Clone, Debug, PartialEq)]
struct Geometry {
    plot: Rect,
    scale: Scale,
    /// The value ticks' labels and widths, parallel to the scale's ticks.
    ticks: Vec<(String, f32)>,
    legend: bool,
    /// The band axis runs down the plot.
    vertical: bool,
    /// Where a host draws the band axis's scrollbar, when it scrolls.
    scrollbar: Option<Rect>,
    /// A continuous axis's range along x, and its ticks: each a value, its
    /// label and the label's width.
    domain: Option<(f64, f64)>,
    x_ticks: Vec<(f64, String, f32)>,
    /// A second value axis, right of the plot, for a second unit: its
    /// scale and its ticks' labels and widths.
    right: Option<(Scale, Vec<(String, f32)>)>,
}

impl Geometry {
    /// Value axis `axis`'s scale: the right one's for 1, where there is one.
    fn scale_of(&self, axis: usize) -> &Scale {
        match (axis, &self.right) {
            (1, Some((scale, _))) => scale,
            _ => &self.scale,
        }
    }
}

/// The value axes: each of the spec's values' axis (0 left, 1 right) and
/// the factor to that axis's unit, each axis's unit, and whether it starts
/// at zero.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ValueAxes {
    pub of: Vec<(usize, f64)>,
    pub units: Vec<Option<String>>,
    pub zero: Vec<bool>,
}

impl ValueAxes {
    /// Value `m`'s axis and factor; the first axis, unconverted, for one
    /// past the spec's.
    pub fn of(&self, m: usize) -> (usize, f64) {
        self.of.get(m).copied().unwrap_or((0, 1.0))
    }
}

/// One frame's marks and texts, as the chart's type lays them out.
#[derive(Default)]
struct Marks {
    bars: Vec<BarMark>,
    runs: Vec<RunMark>,
    points: Vec<PointMark>,
    lines: Vec<LineMark>,
    arcs: Vec<ArcMark>,
    tracks: Vec<Rect>,
    texts: Vec<TextPlacement>,
    legend: Vec<LegendEntry>,
}

/// The rows a continuous chart reads: every one its filter keeps, from
/// Position 0.
#[derive(Default)]
struct Read {
    count: u64,
    keys: Vec<Key>,
}

/// The view controller for one chart. It reads nothing itself: it asks for
/// its Grouping with [`ChartEffect::ViewRequested`], hears the Change
/// Notices that follow with [`Chart::notice`], and each frame asks for the
/// Windows it lacks ([`Chart::begin_frame`]), which the host fills with
/// Keys ([`Chart::set_window`]), labels ([`Chart::set_labels`]) and the
/// values of the cells where they meet ([`Chart::set_values`]) before
/// taking a [`ChartSnapshot`]. Holds nothing proportional to the rows.
pub struct Chart {
    /// The spec drawn: the one asked for, filled, less what the source
    /// cannot give ([`Chart::set_schema`]).
    applied: ChartSpec,
    /// The spec asked for, its missing channels filled once a schema came:
    /// what a host saves.
    asked: ChartSpec,
    unavailable: Vec<Missing>,
    not_applied: Vec<Missing>,
    fields: HashMap<Key, ChartField>,
    /// Each field's colour source: the `color`-role field its values'
    /// colours come from.
    color_sources: HashMap<Key, Key>,
    bands: AxisState,
    /// The labels of the bands in the Window, parallel to it.
    labels: Vec<Option<Value>>,
    cols: Cols,
    /// The values where the bands' Window meets the columns, row by row;
    /// `None` where none has come.
    values: Vec<Option<Value>>,
    effects: VecDeque<ChartEffect>,
    generation: Generation,
    surface: Surface,
    measurer: Measurer,
    now: Timestamp,
    zone: Box<dyn Zone>,
    /// Column Keys in the order first seen: each keeps its paint, even
    /// after its series leaves, so one that returns keeps its colour. It
    /// grows by a Key per series ever seen and is never pruned; a theme's
    /// colours repeat past their count.
    palette: colors::Palette,
    geometry: Option<Geometry>,
    bars: Vec<BarMark>,
    arcs: Vec<ArcMark>,
    tracks: Vec<Rect>,
    texts: Vec<TextPlacement>,
    legend: Vec<LegendEntry>,
    drawn: bool,
    focus: Option<Focus>,
    hovered: Option<MarkId>,
    /// The source's row picks, as the host last set them: held for raw
    /// marks to show (#486), and cleared by Esc; no bar reads them.
    picks: Vec<Key>,
    slices: Vec<MarkId>,
    linked: Vec<Condition>,
    source_count: Option<Value>,
    bindings: BTreeMap<String, Listed>,
    unbound: Vec<String>,
    /// The View Spec last asked for. While the chart is unavailable it is
    /// left stale, at the last one asked for, and nothing reads it then.
    requested: Option<ViewSpec>,
    /// The focused band's Key, asked for with `Locate`.
    locating: Option<Key>,
    tooltip: Option<Tooltip>,
    summary: ChartSummary,
    /// A raw time series's fields, the columns of its values.
    raw: Option<Vec<Key>>,
    read: Read,
    time: Time,
    lod: detail::Lod,
    /// A histogram's bin width, once its range has come.
    bins: Option<f64>,
    points: Vec<PointMark>,
    lines: Vec<LineMark>,
    mark_focus: Option<MarkFocus>,
    timeline: timeline::Timeline,
}

/// The row of the Window holding `position`, or `None` before the Window
/// starts. A Strip item with a Key is always in the Window.
fn window_row(position: Position, window: Position) -> Option<usize> {
    position.checked_sub(window).map(|row| row as usize)
}

impl Chart {
    /// A chart of `spec`, which asks for its Grouping at once, unless its
    /// filter has variables to bind.
    pub fn new(spec: impl Into<ChartSpec>) -> Self {
        let spec = spec.into();
        let effects = VecDeque::new();
        let config = AxisConfig::new(0, 1.0).min_size(1.0 / 1024.0);
        let mut chart = Chart {
            asked: spec.clone(),
            applied: spec,
            unavailable: Vec::new(),
            not_applied: Vec::new(),
            fields: HashMap::new(),
            color_sources: HashMap::new(),
            bands: AxisState::new(config),
            labels: Vec::new(),
            cols: Cols::default(),
            values: Vec::new(),
            effects,
            generation: 0,
            surface: Surface::new(0.0, 0.0),
            measurer: Measurer::new(TextMeasure::Terminal),
            now: Timestamp::UNIX_EPOCH,
            zone: Box::new(FixedOffset(0)),
            palette: colors::Palette::default(),
            geometry: None,
            bars: Vec::new(),
            arcs: Vec::new(),
            tracks: Vec::new(),
            texts: Vec::new(),
            legend: Vec::new(),
            drawn: false,
            focus: None,
            hovered: None,
            picks: Vec::new(),
            slices: Vec::new(),
            linked: Vec::new(),
            source_count: None,
            bindings: BTreeMap::new(),
            unbound: Vec::new(),
            requested: None,
            locating: None,
            tooltip: None,
            summary: ChartSummary::default(),
            raw: None,
            read: Read::default(),
            time: Time::default(),
            lod: detail::Lod::default(),
            bins: None,
            points: Vec::new(),
            lines: Vec::new(),
            mark_focus: None,
            timeline: timeline::Timeline::default(),
        };
        chart.raw = chart.read_fields();
        chart.time.default = chart.applied.window();
        chart.time.window = chart.time.default;
        chart.want_range();
        chart.request_view();
        chart
    }

    /// The spec asked for, with the channels it left out filled once a
    /// schema has come: what a host saves.
    pub fn spec(&self) -> &ChartSpec {
        &self.asked
    }

    /// What a user's save writes: [`Chart::spec`], with the window shown
    /// ([`Chart::time_window`]) as its window, where a zoom, a pan or a
    /// pause has moved it. The spec's own window stays the default until
    /// then, so a chart saved for any other reason keeps it.
    pub fn save(&self) -> ChartSpec {
        let mut spec = self.asked.clone();
        match &mut spec {
            ChartSpec::TimeSeries(ts) => ts.window = self.time.window,
            ChartSpec::StateTimeline(st) => st.window = self.time.window,
            _ => {}
        }
        spec
    }

    /// The source's schema and Grouping Support, as charts see them: each
    /// field's title, unit, role and facts, and what the source can
    /// answer. The spec's missing channels are filled from it
    /// ([`fill`](crate::fill)); a required channel the source cannot give
    /// makes the chart unavailable, naming it, and an optional one, or a
    /// measure in a third unit, is not applied: the chart draws the rest
    /// ([`check`](crate::check)), asking for its view again.
    pub fn set_schema(&mut self, schema: &ChartSchema, support: &GroupingSupport) {
        let sources = self.color_sources.clone();
        for f in &schema.fields {
            self.fields.insert(f.key, f.field.clone());
            // The colour source a field names, if the schema has it as a
            // `color`-role field the source can split columns by.
            let source = (f.field.facts.color.as_ref()).and_then(|name| {
                (schema.fields.iter())
                    .find(|c| c.name == *name && c.roles.contains(&Role::Color))
                    .map(|c| c.key)
                    .filter(|&c| support.pivots(c))
            });
            match source {
                Some(color) => self.color_sources.insert(f.key, color),
                None => self.color_sources.remove(&f.key),
            };
        }
        self.asked = fill(self.asked.clone(), schema);
        let availability = check(&self.asked, schema, support);
        self.unavailable = availability.unavailable;
        self.not_applied = availability.not_applied;
        match self.color_sources == sources {
            true => self.respec(availability.applied),
            // What the chart reads has changed, if not its spec.
            false => self.redraw(availability.applied),
        }
    }

    /// Names `color`, a field whose values are colours, as the colour
    /// source of `field`: each series or state of `field` takes the colour
    /// its rows carry there, ahead of a level or the palette. `None`
    /// names none. A schema's own (`Chart::set_schema`) sets these.
    pub fn set_color_source(&mut self, field: Key, color: Option<Key>) {
        let before = self.color_sources.get(&field).copied();
        match color {
            Some(color) => self.color_sources.insert(field, color),
            None => self.color_sources.remove(&field),
        };
        if before != color {
            self.reread();
        }
    }

    /// Draws the spec drawn again: what it reads has changed.
    fn reread(&mut self) {
        self.redraw(self.applied.clone());
    }

    /// Draws `spec` from now, unless it is the one drawn.
    fn respec(&mut self, spec: ChartSpec) {
        if spec == self.applied && self.unavailable.is_empty() {
            return;
        }
        self.redraw(spec);
    }

    /// Draws `spec` from now: everything held for the last one is dropped,
    /// and its view asked for.
    fn redraw(&mut self, spec: ChartSpec) {
        self.applied = spec;
        self.raw = self.read_fields();
        (self.time.default, self.time.window) = (self.applied.window(), self.applied.window());
        let history = self.timeline.history.take().map(|h| h.restarted());
        self.timeline = timeline::Timeline {
            history,
            ..timeline::Timeline::default()
        };
        self.time.requested = None;
        self.read = Read::default();
        self.values.clear();
        self.labels.clear();
        self.cols = Cols::default();
        self.lod = detail::Lod::default();
        self.bins = None;
        self.want_range();
        self.request_view();
    }

    /// The channels the chart cannot draw: while any is listed it is
    /// unavailable and draws nothing.
    pub fn unavailable(&self) -> &[Missing] {
        &self.unavailable
    }

    /// The channels the chart draws without.
    pub fn not_applied(&self) -> &[Missing] {
        &self.not_applied
    }

    /// How the field `key` is titled and its values written.
    pub fn set_field(&mut self, key: Key, field: ChartField) {
        self.fields.insert(key, field);
    }

    /// How texts are measured. Default [`TextMeasure::Terminal`]. A change
    /// forgets every measured width; the layout follows at the next
    /// [`Chart::begin_frame`].
    pub fn set_text_measure(&mut self, measure: TextMeasure) {
        self.measurer.set_mode(measure);
    }

    /// The time relative dates count from, and a live window ends at; the
    /// chart reads no clock. A live window that has moved past the rows
    /// last asked for asks again.
    pub fn set_now(&mut self, now: Timestamp) {
        self.now = now;
        self.want_range();
    }

    /// The zone dates are written in. Default UTC.
    pub fn set_zone(&mut self, zone: Box<dyn Zone>) {
        self.zone = zone;
    }

    /// The next Effect for the host, if any.
    pub fn poll_effect(&mut self) -> Option<ChartEffect> {
        self.effects.pop_front()
    }

    /// The host's answers to [`ChartEffect::MeasureText`].
    pub fn measured(&mut self, widths: &[(String, TextStyle, f32)]) {
        for (text, style, width) in widths {
            self.measurer.answer(text, *style, *width);
        }
    }

    /// The band axis: its count, Window, Scroll Anchor and Strip.
    pub fn bands(&self) -> &AxisState {
        &self.bands
    }

    /// How many columns the Table Source shows. Only the first
    /// [`MAX_SERIES`] are read and drawn, a bar each per band.
    pub fn columns(&self) -> u64 {
        self.cols.count
    }

    /// A Change Notice about the bands (`Axis::Rows`) or the columns
    /// (`Axis::Cols`). Any notice that may have changed the Keys drops the
    /// Window, which the next frame asks for again; one about content
    /// drops only the values. A group opening or closing means nothing to
    /// a chart, whose Grouping has none.
    pub fn notice(&mut self, axis: Axis, notice: ChangeNotice) {
        let continuous = self.applied.continuous();
        if axis == Axis::Cols && self.raw.is_some() {
            return;
        }
        let count = match axis {
            Axis::Rows if continuous => self.read.count,
            Axis::Rows => self.bands.measure().count(),
            Axis::Cols => self.cols.count,
        };
        let count = match notice {
            ChangeNotice::Reset(n) | ChangeNotice::Refiltered(n) => Some(n),
            ChangeNotice::Inserted { n, .. } => Some(count.saturating_add(n)),
            ChangeNotice::Removed { at, n } => Some(count - n.min(count.saturating_sub(at))),
            ChangeNotice::Reordered => Some(count),
            ChangeNotice::ContentChanged(_) => {
                self.values.clear();
                return;
            }
            _ => None,
        };
        let Some(count) = count else { return };
        if let (Axis::Rows, ChangeNotice::Removed { at, n }, ChartSpec::StateTimeline(_)) =
            (axis, notice, &self.applied)
        {
            self.record_removed(at, n);
        }
        self.values.clear();
        match axis {
            Axis::Rows if continuous => {
                self.read = Read {
                    count,
                    keys: Vec::new(),
                };
                self.labels.clear();
            }
            Axis::Rows => {
                self.bands.set_count(count);
                self.bands.clamp_anchor();
                self.labels.clear();
            }
            Axis::Cols => {
                self.cols = Cols {
                    count,
                    ..Cols::default()
                };
            }
        }
    }

    /// Starts a frame on `surface`: advances the generation and returns the
    /// Windows the host must fill before taking the Snapshot.
    pub fn begin_frame(&mut self, surface: Surface) -> ChartRequests {
        self.generation += 1;
        self.surface = surface.valid();
        self.want_range();
        self.lay_out_axes();
        self.choose_detail();
        let cols = (self.raw.is_none() && self.cols.keys.is_empty() && self.cols.count > 0)
            .then(|| 0..self.cols.count.min(MAX_SERIES));
        let rows = match self.applied.continuous() {
            true => (self.read.keys.len() as u64 != self.read.count).then_some(0..self.read.count),
            false => self.bands.window_request(),
        };
        if matches!(self.applied, ChartSpec::StateTimeline(_)) {
            self.ask_history();
        }
        let history = self.history_request();
        ChartRequests {
            rows,
            cols,
            history,
        }
    }

    /// The field whose values are the chart's series (or a timeline's
    /// states), and its colour source, where it names one.
    fn color_source(&self) -> Option<(Key, Key)> {
        let field = match &self.applied {
            ChartSpec::StateTimeline(st) => Some(st.state),
            spec => spec.series(),
        }?;
        Some((field, *self.color_sources.get(&field)?))
    }

    /// The base fields a raw chart reads from each row: the spec's, and
    /// the colour source of its series or states last.
    fn read_fields(&self) -> Option<Vec<Key>> {
        let mut fields = self.applied.raw_fields()?;
        fields.extend(self.color_source().map(|(_, color)| color));
        Some(fields)
    }

    /// Where a column's group path holds its colour source's value, the
    /// level after its series: a host hands those values over with
    /// [`Chart::set_colors`], and the column's label is its series, the
    /// level before.
    pub fn color_level(&self) -> Option<usize> {
        self.raw.is_none().then_some(())?;
        let (field, _) = self.color_source()?;
        let levels = &self.requested.as_ref()?.grouping.as_ref()?.col_levels;
        let fields = levels.iter().filter(|l| !matches!(l, Level::Values));
        let at = fields.into_iter().position(|l| is_level_of(l, field))?;
        Some(at + 1)
    }

    /// The values of the colour source at Positions `start..` on the
    /// columns, for each column's series: each a colour where it reads as
    /// one (`#rrggbb`).
    pub fn set_colors(&mut self, start: Position, colors: &[Value]) {
        for (i, color) in colors.iter().enumerate() {
            let label = self.cols.labels.get(start as usize + i).cloned().flatten();
            if let (Some(label), Value::Text(text)) = (label, color)
                && let Some(color) = Color::parse(text)
            {
                self.palette.source(timeline::identity(&label), color);
            }
        }
    }

    /// Learns the colours a raw chart's rows carry: each row's series (or
    /// state) and its colour source's value, the last field read.
    fn learn_colors(&mut self) {
        let (Some(fields), Some(_)) = (&self.raw, self.color_source()) else {
            return;
        };
        let w = fields.len();
        let at = match &self.applied {
            ChartSpec::StateTimeline(_) => 1,
            ChartSpec::TimeSeries(ts) => {
                1 + ts.y.iter().filter(|y| y.value.field.is_some()).count()
            }
            _ => return,
        };
        let learned: Vec<(String, Color)> = (self.values.chunks(w))
            .filter_map(|row| {
                let value = row.get(at)?.as_ref()?;
                let Some(Some(Value::Text(text))) = row.get(w - 1) else {
                    return None;
                };
                Some((timeline::identity(value), Color::parse(text)?))
            })
            .collect();
        for (label, color) in learned {
            self.palette.source(label, color);
        }
    }

    /// In a raw time series, the base fields each row's values are read
    /// from, in order: the columns of [`Chart::set_values`] and
    /// [`Chart::missing_values`] are these, not the source's columns, which
    /// it does not read.
    pub fn raw_fields(&self) -> Option<&[Key]> {
        self.raw.as_deref()
    }

    /// Where the rows held start, and how many there are: the band axis's
    /// Window, or a continuous chart's every row from Position 0.
    fn row_window(&self) -> (Position, usize) {
        match self.applied.continuous() {
            true => (0, self.read.keys.len()),
            false => {
                let m = self.bands.measure();
                (m.window_start(), m.window_len())
            }
        }
    }

    /// Fills the Window on `axis` with the Keys for Positions `start..`.
    /// Keys past the count are ignored. The values go with it, so the host
    /// sends them again ([`Chart::missing_values`]). The columns are few and
    /// read whole: their Window takes Keys only from Position 0, as
    /// [`Chart::begin_frame`] asks, and any other answer is dropped, so the
    /// next frame asks again. A time series's window of time is
    /// [`Chart::set_time_window`].
    pub fn set_window(&mut self, axis: Axis, start: Position, keys: &[Key]) {
        self.values.clear();
        match axis {
            Axis::Rows if self.applied.continuous() => {
                if start == 0 {
                    let n = self.read.count as usize;
                    self.read.keys = keys[..keys.len().min(n)].to_vec();
                    self.labels = vec![None; self.read.keys.len()];
                }
            }
            Axis::Rows => {
                self.bands.set_window(start, keys);
                self.labels = vec![None; self.bands.measure().window_len()];
                self.refocus_bands();
            }
            Axis::Cols if self.raw.is_some() => {}
            Axis::Cols => {
                let n = self.cols.count.min(MAX_SERIES).saturating_sub(start) as usize;
                if start == 0 {
                    self.cols.keys = keys[..keys.len().min(n)].to_vec();
                    self.cols.labels = vec![None; self.cols.keys.len()];
                    self.refocus_columns();
                }
            }
        }
    }

    /// The labels of the items at Positions `start..` on `axis`, as their
    /// group values: a band's category, a column's series (`Null` where it
    /// has none). Positions outside the Window are ignored.
    pub fn set_labels(&mut self, axis: Axis, start: Position, labels: &[Value]) {
        let (first, held) = match axis {
            Axis::Rows => (self.row_window().0, &mut self.labels),
            Axis::Cols => (0, &mut self.cols.labels),
        };
        for (i, label) in labels.iter().enumerate() {
            let Some(at) = (start + i as u64).checked_sub(first) else {
                continue;
            };
            if let Some(slot) = held.get_mut(at as usize) {
                *slot = Some(label.clone());
            }
        }
    }

    /// The block of cells whose values the chart lacks, as the bands'
    /// Positions and the columns', if any: where the Windows meet.
    pub fn missing_values(&self) -> Option<(Range<Position>, Range<Position>)> {
        let ((start, rows), cols) = (self.row_window(), self.width());
        let complete = self.values.len() == rows * cols && self.values.iter().all(Option::is_some);
        (rows > 0 && cols > 0 && !complete).then(|| (start..start + rows as u64, 0..cols as u64))
    }

    /// The values of the cells from band Position `row` and column
    /// Position `col`, `width` columns a row, row by row: what the Table
    /// Source's grouped cells hold (`Null` where no rows meet). Cells
    /// outside the Windows are ignored.
    pub fn set_values(&mut self, row: Position, col: Position, width: usize, values: &[Value]) {
        let ((start, rows), cols) = (self.row_window(), self.width());
        if self.values.len() != rows * cols {
            self.values = vec![None; rows * cols];
        }
        if width == 0 {
            return;
        }
        for (i, value) in values.iter().enumerate() {
            let (r, c) = (row + (i / width) as u64, col + (i % width) as u64);
            let Some(r) = r.checked_sub(start).filter(|&r| r < rows as u64) else {
                continue;
            };
            if c < cols as u64 {
                self.values[r as usize * cols + c as usize] = Some(value.clone());
            }
        }
        if self.probing() {
            self.probed();
        }
        self.learn_colors();
        self.record();
    }

    /// Lays out the frame and returns the Snapshot, whose damage covers
    /// every change since the previous one.
    pub fn snapshot(&mut self) -> ChartSnapshot<'_> {
        self.lay_out_axes();
        self.bands.layout();
        let new = self.marks();
        let first = !self.drawn;
        // Marks compared without their overlay flags, which are damage of
        // their own.
        let bare = |f: MarkFlags| MarkFlags {
            pending: f.pending,
            ..MarkFlags::default()
        };
        let unflagged = |bars: &[BarMark], arcs: &[ArcMark]| {
            let bars: Vec<BarMark> = (bars.iter())
                .map(|b| BarMark {
                    flags: bare(b.flags),
                    ..*b
                })
                .collect();
            let arcs: Vec<ArcMark> = (arcs.iter())
                .map(|a| ArcMark {
                    flags: bare(a.flags),
                    ..*a
                })
                .collect();
            (bars, arcs)
        };
        let bare_points = |points: &[PointMark]| -> Vec<PointMark> {
            (points.iter())
                .map(|p| PointMark {
                    flags: bare(p.flags),
                    ..*p
                })
                .collect()
        };
        let bare_runs = |runs: &[RunMark]| -> Vec<RunMark> {
            (runs.iter())
                .map(|r| RunMark {
                    flags: bare(r.flags),
                    ..*r
                })
                .collect()
        };
        let marks = unflagged(&new.bars, &new.arcs) != unflagged(&self.bars, &self.arcs)
            || bare_runs(&new.runs) != bare_runs(&self.timeline.drawn)
            || new.tracks != self.tracks
            || bare_points(&new.points) != bare_points(&self.points)
            || new.lines != self.lines;
        let flags = |bars: &[BarMark], arcs: &[ArcMark], points: &[PointMark], runs: &[RunMark]| {
            (bars.iter().map(|b| b.flags))
                .chain(arcs.iter().map(|a| a.flags))
                .chain(points.iter().map(|p| p.flags))
                .chain(runs.iter().map(|r| r.flags))
                .collect::<Vec<MarkFlags>>()
        };
        let overlay_was = (
            flags(&self.bars, &self.arcs, &self.points, &self.timeline.drawn),
            self.tooltip.clone(),
        );
        let layout = new.texts != self.texts || new.legend != self.legend;
        self.drawn = true;
        (self.bars, self.arcs, self.tracks) = (new.bars, new.arcs, new.tracks);
        (self.points, self.lines) = (new.points, new.lines);
        self.timeline.drawn = new.runs;
        (self.texts, self.legend) = (new.texts, new.legend);
        self.tooltip = self.tooltip_model();
        self.summary = self.summary_model();
        let overlay_now = (
            flags(&self.bars, &self.arcs, &self.points, &self.timeline.drawn),
            self.tooltip.clone(),
        );
        let damage = ChartDamage {
            layout: first || layout,
            marks: first || marks,
            overlay: first || overlay_was != overlay_now,
        };
        let wanted = self.measurer.take_wanted();
        if !wanted.is_empty() {
            self.effects.push_back(ChartEffect::MeasureText(wanted));
        }
        let plot = self.geometry.as_ref().map_or(EMPTY, |g| g.plot);
        ChartSnapshot {
            generation: self.generation,
            damage,
            width: self.surface.width,
            height: self.surface.height,
            plot,
            bars: &self.bars,
            runs: &self.timeline.drawn,
            points: &self.points,
            lines: &self.lines,
            shown: self.shown(),
            texts: &self.texts,
            legend: &self.legend,
            colors: &self.palette.declared,
            arcs: &self.arcs,
            tracks: &self.tracks,
            bands: self.bands.strip(),
            thumb: self.bands.thumb(),
            vertical: self.geometry.as_ref().is_some_and(|g| g.vertical),
            scrollbar: self.geometry.as_ref().and_then(|g| g.scrollbar),
            tooltip: self.tooltip.as_ref(),
            summary: &self.summary,
            unbound: &self.unbound,
            unavailable: &self.unavailable,
            not_applied: &self.not_applied,
        }
    }

    /// The time a time series shows now.
    fn shown(&self) -> Option<Shown> {
        if !matches!(self.applied, ChartSpec::TimeSeries(_)) {
            return None;
        }
        let (from, to) = self.geometry.as_ref()?.domain?;
        Some(Shown {
            from: at_ms(from),
            to: at_ms(to),
            live: self.time.window.is_some_and(|w| w.live()),
            paused: self.paused(),
            resolution: self.resolution(),
        })
    }

    fn ctx(&self) -> FormatContext<'_> {
        FormatContext::new(self.now, self.zone.as_ref())
    }

    /// A group value as Stable Text, written as the field `key` says; a
    /// null or empty group is labelled as the Grid's adapters label one.
    fn stable(&self, value: &Value, key: Option<Key>) -> String {
        match value {
            Value::Null => return NULL_LABEL.to_owned(),
            Value::Text(t) if t.is_empty() => return EMPTY_LABEL.to_owned(),
            _ => {}
        }
        let field = key.and_then(|k| self.fields.get(&k));
        let (unit, role, options) = match field {
            Some(f) => (f.unit.as_deref(), f.role, f.options.clone()),
            None => (None, Role::None, FormatOptions::default()),
        };
        format_stable(value, unit, role, &options, &self.ctx()).text
    }

    /// The unit the first value axis is in.
    fn value_unit(&self) -> Option<String> {
        self.value_axes().units[0].clone()
    }

    /// The unit the spec's `m`th value is in, by the aggregate's table.
    fn measure_unit(&self, m: usize) -> Option<String> {
        let values = self.applied.values();
        let v = values.get(m)?;
        measure_unit(v, v.field.and_then(|k| self.fields.get(&k)))
    }

    /// Which value axis each of the spec's values is drawn on, and how its
    /// values convert to that axis's unit: compatible units share an axis
    /// in the first one's unit, and a second unit takes a second axis (a
    /// third is never drawn: [`check`] leaves it out). An axis starts at
    /// zero unless every value on it is of a declared measure that neither
    /// sums nor counts.
    pub(crate) fn value_axes(&self) -> ValueAxes {
        let values = self.applied.values();
        let units: Vec<Option<String>> = (0..values.len()).map(|m| self.measure_unit(m)).collect();
        let assigned = assign_axes(&units);
        let mut axes = ValueAxes::default();
        for (m, v) in values.iter().enumerate() {
            let a = assigned[m].unwrap_or(0).min(axes.units.len());
            if a == axes.units.len() {
                axes.units.push(units[m].clone());
                axes.zero.push(false);
            }
            let factor = match (&units[m], &axes.units[a]) {
                (Some(from), Some(to)) => unit_factor(from, to).unwrap_or(1.0),
                _ => 1.0,
            };
            let summed = matches!(v.aggregate.as_str(), "count" | "sum");
            let zero = match v.field.and_then(|k| self.fields.get(&k)) {
                Some(f) if f.facts.measure() => summed || f.facts.from_zero(),
                _ => true,
            };
            axes.zero[a] |= zero;
            axes.of.push((a, factor));
        }
        if axes.units.is_empty() {
            axes.units.push(None);
            axes.zero.push(true);
        }
        axes
    }

    /// How an aggregate is titled: "Count", or "sum of Load".
    fn value_title(&self, value: &AggregateValue) -> String {
        let title = value.field.map(|k| {
            (self.fields.get(&k)).map_or_else(|| format!("#{}", k.0), |f| f.title.clone())
        });
        match (value.aggregate.as_str(), title) {
            ("count", None) => "Count".to_owned(),
            (aggregate, None) => aggregate.to_owned(),
            (aggregate, Some(title)) => format!("{aggregate} of {title}"),
        }
    }

    fn numbers(&self) -> impl Iterator<Item = f64> + '_ {
        self.values.iter().flatten().filter_map(number)
    }

    /// Works out the plot area and value scale from the values held, and
    /// sizes the band axis to the plot.
    fn lay_out_axes(&mut self) {
        if self.applied.continuous() {
            return self.lay_out_continuous();
        }
        if matches!(self.applied, ChartSpec::StateTimeline(_)) {
            self.geometry = self.lay_out_timeline();
            return;
        }
        if !matches!(self.applied, ChartSpec::Bar(_)) {
            self.geometry = self.lay_out_whole();
            return;
        }
        self.lay_out_bars(false);
        // Bands the plot cannot hold at their least width scroll, with a
        // line under the ticks for the scrollbar.
        if self
            .geometry
            .as_ref()
            .is_some_and(|g| g.scrollbar.is_none())
            && self.bands.thumb().size < 1.0
        {
            self.lay_out_bars(true);
        }
    }

    fn lay_out_bars(&mut self, scrollbar: bool) {
        let s = self.surface;
        let (lh, cw) = (self.measurer.line_height(), self.measurer.char_width());
        let legend = self.cols.keys.len() > 1;
        let top = if legend { lh } else { 0.0 };
        let height = s.height - top - lh - if scrollbar { lh } else { 0.0 };
        if height <= 0.0 || s.width <= 0.0 {
            self.geometry = None;
            return;
        }
        let intervals = (height / (2.0 * lh)).floor().max(1.0) as usize;
        // Bars start at zero, on the axis of their value's unit.
        let axes = self.value_axes();
        let width = self.cols.keys.len().max(1);
        let numbers = |axis: usize| -> Vec<f64> {
            (self.values.iter().enumerate())
                .filter_map(|(i, v)| {
                    let (a, factor) = axes.of(self.measure_of(i % width));
                    (a == axis).then(|| v.as_ref().and_then(number).map(|n| n * factor))?
                })
                .collect()
        };
        let (left_numbers, right_numbers) = (numbers(0), numbers(1));
        let scale = Scale::new(left_numbers.into_iter(), intervals);
        let labels = self.tick_labels(&scale, axes.units[0].clone());
        // A second unit's axis shows once it has a value to place.
        let right_axis = match axes.units.len() > 1 && !right_numbers.is_empty() {
            true => {
                let scale = Scale::new(right_numbers.into_iter(), intervals);
                let labels = self.tick_labels(&scale, axes.units[1].clone());
                Some((scale, labels))
            }
            false => None,
        };
        let widest = labels.iter().map(|(_, w)| *w).fold(0.0, f32::max);
        // The plot's edges sit on dots, and on whole cells for a terminal.
        let (gx, gy) = match self.measurer.cells() {
            true => (1.0, 1.0),
            false => (s.dots_x, s.dots_y),
        };
        let left = ((widest + cw).min(s.width * 0.4) * gx).ceil() / gx;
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
        let count = self.bands.measure().count();
        // Bars keep a fixed least width, a character or a dot, whichever is
        // wider; past that the band axis outgrows the plot and scrolls.
        let bars = self.cols.keys.len().max(1) as f32;
        let least = bars * cw.max(1.0 / s.dots_x) / BAR_SHARE;
        let band = match count {
            0 => plot.width,
            n => (plot.width / n as f32).max(least),
        };
        self.bands.set_extent(plot.width);
        self.bands.set_default_size(band);
        self.bands.clamp_anchor();
        self.geometry = Some(Geometry {
            plot,
            scale,
            ticks: labels,
            legend,
            vertical: false,
            scrollbar: scrollbar.then_some(Rect {
                x: plot.x,
                y: plot.y + plot.height + lh,
                width: plot.width,
                height: lh,
            }),
            domain: None,
            x_ticks: Vec::new(),
            right: right_axis,
        });
    }

    /// A value axis's tick labels in `unit`, as Stable Text with their
    /// widths.
    fn tick_labels(&mut self, scale: &Scale, unit: Option<String>) -> Vec<(String, f32)> {
        let options = FormatOptions {
            decimals: Some(scale.decimals()),
            ..FormatOptions::default()
        };
        let texts: Vec<String> = (scale.ticks.iter())
            .map(|&t| {
                let ctx = self.ctx();
                format_stable(
                    &Value::Number(t),
                    unit.as_deref(),
                    Role::None,
                    &options,
                    &ctx,
                )
                .text
            })
            .collect();
        texts
            .into_iter()
            .map(|t| {
                let w = self.measurer.width(&t, TextStyle::Tick);
                (t, w)
            })
            .collect()
    }

    /// The paint of the mark column `c` (Key `col`) draws with `value`:
    /// its threshold step's level where its value's field declares
    /// thresholds and the value reaches one, else its series colour.
    fn level_paint(&mut self, c: usize, col: Key, value: Option<f64>) -> Paint {
        let label = self.legend_text(c);
        let series = (self.applied.series().is_some())
            .then(|| self.cols.labels.get(c).cloned().flatten())
            .flatten()
            .map(|v| timeline::identity(&v));
        let painted = self.series_paint(col, &label, series.as_deref());
        let level = value.and_then(|v| {
            let values = self.applied.values();
            let field = values.get(self.measure_of(c))?.field?;
            self.fields.get(&field)?.facts.level_at(v)
        });
        Self::with_level(painted, level)
    }

    /// How a mark is flagged: focused, hovered, picked (a Slice; row picks
    /// hold row Keys, never a band's, and show on raw marks only, #486),
    /// pending.
    fn flags(&self, mark: MarkId, pending: bool, focused: Option<MarkId>) -> MarkFlags {
        MarkFlags {
            pending,
            hovered: self.hovered == Some(mark),
            focused: focused == Some(mark),
            picked: self.slices.contains(&mark),
        }
    }

    /// The label of band row `row` of the Window, as Stable Text; empty
    /// where the band is the Grand Total, or its label has not come.
    fn band_label(&self, row: usize) -> String {
        let Some(category) = self.applied.category() else {
            return String::new();
        };
        // A state timeline's bands are rows: each labelled by its `row`.
        if matches!(self.applied, ChartSpec::StateTimeline(_)) {
            let held = self.values.get(row * self.width()).cloned().flatten();
            return held.map_or_else(String::new, |l| self.stable(&l, Some(category)));
        }
        (self.labels.get(row).cloned().flatten())
            .map_or_else(String::new, |l| self.stable(&l, Some(category)))
    }

    /// The marks and texts for the frame, as the chart's type lays them out.
    fn marks(&mut self) -> Marks {
        let mut marks = Marks::default();
        let Some(g) = self.geometry.clone() else {
            return marks;
        };
        if !self.unbound.is_empty() || !self.unavailable.is_empty() {
            return marks;
        }
        match self.applied {
            ChartSpec::Bar(_) => {
                let (bars, texts, legend) = self.bar_marks(&g);
                (marks.bars, marks.texts, marks.legend) = (bars, texts, legend);
            }
            ChartSpec::Stat(_) => self.stat_marks(&g, &mut marks),
            ChartSpec::Gauge(_) => self.gauge_marks(&g, &mut marks),
            ChartSpec::StateTimeline(_) => self.timeline_marks(&g, &mut marks),
            _ => self.continuous_marks(&g, &mut marks),
        }
        if self.measurer.cells() {
            for text in &mut marks.texts {
                (text.x, text.y) = (text.x.round(), text.y.round());
            }
        }
        marks
    }

    /// A bar chart's bars, texts and legend.
    fn bar_marks(&mut self, g: &Geometry) -> (Vec<BarMark>, Vec<TextPlacement>, Vec<LegendEntry>) {
        let (mut bars, mut texts, mut legend) = (Vec::new(), Vec::new(), Vec::new());
        let focused = self.focus();
        let s = self.surface;
        let (lh, cw) = (self.measurer.line_height(), self.measurer.char_width());
        let snap_x = |v: f32| (v * s.dots_x).round() / s.dots_x;
        let snap_y = |v: f32| (v * s.dots_y).round() / s.dots_y;
        let (plot, scale) = (g.plot, &g.scale);
        let bottom = plot.y + plot.height;
        let axes = self.value_axes();
        let at_on = |axis: usize, v: f64| snap_y(g.scale_of(axis).at(v, plot.y, bottom));
        let at = |v: f64| at_on(0, v);
        let cols = self.cols.keys.clone();
        let window = self.bands.measure().window_start();
        let strip: Vec<_> = self.bands.strip().to_vec();
        for item in &strip {
            let Some(key) = item.key else { continue };
            let Some(row) = window_row(item.position, window) else {
                continue;
            };
            let slot = item.size * BAR_SHARE / cols.len().max(1) as f32;
            let start = plot.x + item.offset + item.size * (1.0 - BAR_SHARE) / 2.0;
            for (c, &col) in cols.iter().enumerate() {
                let x0 = snap_x(start + c as f32 * slot).max(plot.x);
                let x1 = snap_x(start + (c + 1) as f32 * slot).min(plot.x + plot.width);
                if x1 <= x0 {
                    continue;
                }
                let value = self.values.get(row * cols.len() + c).cloned().flatten();
                let pending = value.is_none();
                let plotted = value.as_ref().and_then(number);
                let (axis, factor) = axes.of(self.measure_of(c));
                let base = at_on(axis, 0.0);
                let top = plotted.map_or(base, |v| at_on(axis, v * factor));
                let paint = self.level_paint(c, col, plotted);
                bars.push(BarMark {
                    variant: paint.variant(),
                    rect: Rect {
                        x: x0,
                        y: top.min(base),
                        width: x1 - x0,
                        height: (top - base).abs(),
                    },
                    key,
                    series: col,
                    value: plotted,
                    paint,
                    flags: self.flags(MarkId { key, series: col }, pending, focused),
                });
            }
        }
        // Value ticks, right-aligned before the plot, each on its line.
        for (t, (text, width)) in scale.ticks.iter().zip(g.ticks.iter().cloned()) {
            let y = (at(*t) - lh / 2.0).clamp(0.0, (bottom - lh).max(0.0));
            texts.push(TextPlacement {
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
                texts.push(TextPlacement {
                    x: plot.x + plot.width + cw,
                    y,
                    width,
                    text,
                    style: TextStyle::Tick,
                });
            }
        }
        // Category ticks under their bands, every `stride`th so the widest
        // fits.
        let x = self.applied.category();
        let mut named: Vec<(Position, f32, f32, String, f32)> = Vec::new();
        for item in &strip {
            let Some(Some(label)) =
                window_row(item.position, window).and_then(|r| self.labels.get(r))
            else {
                continue;
            };
            let text = self.stable(label, x);
            let width = self.measurer.width(&text, TextStyle::Tick);
            named.push((item.position, item.offset, item.size, text, width));
        }
        let widest = named.iter().map(|n| n.4).fold(0.0, f32::max);
        let band = strip.first().map_or(1.0, |it| it.size);
        let stride = ((widest + cw) / band).ceil().max(1.0) as u64;
        for (p, offset, size, text, width) in named {
            if p % stride != 0 {
                continue;
            }
            let centre = plot.x + offset + size / 2.0;
            let x = (centre - width / 2.0).clamp(plot.x, (s.width - width).max(plot.x));
            texts.push(TextPlacement {
                text,
                x,
                y: bottom,
                width,
                style: TextStyle::Tick,
            });
        }
        if g.legend {
            let mut x = 0.0;
            for (c, &col) in cols.iter().enumerate() {
                let text = self.legend_text(c);
                let width = self.measurer.width(&text, TextStyle::Legend);
                let end = x + cw * 2.0 + width;
                if end > s.width {
                    break;
                }
                let paint = self.level_paint(c, col, None);
                legend.push(LegendEntry {
                    variant: paint.variant(),
                    swatch: Rect {
                        x,
                        y: 0.0,
                        width: cw,
                        height: lh,
                    },
                    paint,
                });
                texts.push(TextPlacement {
                    text,
                    x: x + cw * 2.0,
                    y: 0.0,
                    width,
                    style: TextStyle::Legend,
                });
                x = end + cw * 2.0;
            }
        }
        (bars, texts, legend)
    }

    /// A column's legend label: its series, and its value's title where
    /// each band shows several values.
    fn legend_text(&self, col: usize) -> String {
        let values = self.applied.values();
        let series = self.applied.series();
        let label = self.cols.labels.get(col).cloned().flatten();
        // The values level is the innermost column level (`ChartSpec::grouping`),
        // so column `col` shows value `col % values.len()`.
        let named = series.zip(label).map(|(k, v)| self.stable(&v, Some(k)));
        let value = (values.len() > 1).then(|| self.value_title(&values[col % values.len()]));
        match (named, value) {
            (Some(s), Some(v)) => format!("{s} {v}"),
            (Some(s), None) => s,
            (None, Some(v)) => v,
            (None, None) => self.value_title(&values[0]),
        }
    }
}

const EMPTY: Rect = Rect {
    x: 0.0,
    y: 0.0,
    width: 0.0,
    height: 0.0,
};

/// Whether `level` groups by `field`.
fn is_level_of(level: &Level, field: Key) -> bool {
    matches!(level, Level::Field { field: f, .. } if *f == field)
}

/// A value as a number to plot; `None` for one that is not a number.
fn number(value: &Value) -> Option<f64> {
    match *value {
        Value::Int(n) => Some(n as f64),
        Value::UInt(n) => Some(n as f64),
        Value::Number(n) if n.is_finite() => Some(n),
        _ => None,
    }
}
