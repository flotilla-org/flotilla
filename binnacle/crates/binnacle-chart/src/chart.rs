//! The Chart: geometry, scales and marks for one chart, holding values only
//! for the Window of bands it shows.

mod detail;
mod gauge;
mod interact;
mod series;
mod time;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ops::Range;

use binnacle_core::{
    AggregateValue, Axis, AxisConfig, AxisState, ChangeNotice, Condition, DrillDown, Generation,
    Key, Position, Rect, Value as Listed, ViewSpec,
};
use binnacle_format::{
    FixedOffset, FormatContext, FormatOptions, Role, Timestamp, Value, Zone, format_stable,
};

use crate::scale::Scale;
use crate::snapshot::{
    ArcMark, BarMark, ChartDamage, ChartSnapshot, ChartSummary, LegendEntry, LineMark, MarkFlags,
    MarkId, Paint, PointMark, Shown, TextPlacement, Tooltip,
};
use crate::spec::{ChartSpec, TimeWindow};
use crate::text::{Measurer, TextMeasure, TextStyle};
use interact::Focus;
use series::{Time, at_ms};
use time::MarkFocus;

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
}

/// The Windows [`Chart::begin_frame`] asks the host to fill: `rows` the
/// bands' Positions, `cols` the bars' (series and values) Positions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartRequests {
    pub rows: Option<Range<Position>>,
    pub cols: Option<Range<Position>>,
}

impl ChartRequests {
    pub fn is_empty(&self) -> bool {
        self.rows.is_none() && self.cols.is_none()
    }
}

/// How a field's values are titled and written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartField {
    pub title: String,
    pub unit: Option<String>,
    pub role: Role,
    pub options: FormatOptions,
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
}

/// One frame's marks and texts, as the chart's type lays them out.
#[derive(Default)]
struct Marks {
    bars: Vec<BarMark>,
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
    spec: ChartSpec,
    fields: HashMap<Key, ChartField>,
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
    paints: Vec<Key>,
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
            spec,
            fields: HashMap::new(),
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
            paints: Vec::new(),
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
        };
        chart.raw = chart.spec.raw_fields();
        if let ChartSpec::TimeSeries(ts) = &chart.spec {
            (chart.time.default, chart.time.window) = (ts.window, ts.window);
        }
        chart.want_range();
        chart.request_view();
        chart
    }

    pub fn spec(&self) -> &ChartSpec {
        &self.spec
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
        let continuous = self.spec.continuous();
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
        let rows = match self.spec.continuous() {
            true => (self.read.keys.len() as u64 != self.read.count).then_some(0..self.read.count),
            false => self.bands.window_request(),
        };
        ChartRequests { rows, cols }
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
        match self.spec.continuous() {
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
            Axis::Rows if self.spec.continuous() => {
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
        let marks = unflagged(&new.bars, &new.arcs) != unflagged(&self.bars, &self.arcs)
            || new.tracks != self.tracks
            || bare_points(&new.points) != bare_points(&self.points)
            || new.lines != self.lines;
        let flags = |bars: &[BarMark], arcs: &[ArcMark], points: &[PointMark]| -> Vec<MarkFlags> {
            (bars.iter().map(|b| b.flags))
                .chain(arcs.iter().map(|a| a.flags))
                .chain(points.iter().map(|p| p.flags))
                .collect()
        };
        let overlay_was = (
            flags(&self.bars, &self.arcs, &self.points),
            self.tooltip.clone(),
        );
        let layout = new.texts != self.texts || new.legend != self.legend;
        self.drawn = true;
        (self.bars, self.arcs, self.tracks) = (new.bars, new.arcs, new.tracks);
        (self.points, self.lines) = (new.points, new.lines);
        (self.texts, self.legend) = (new.texts, new.legend);
        self.tooltip = self.tooltip_model();
        self.summary = self.summary_model();
        let overlay_now = (
            flags(&self.bars, &self.arcs, &self.points),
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
            points: &self.points,
            lines: &self.lines,
            shown: self.shown(),
            texts: &self.texts,
            legend: &self.legend,
            arcs: &self.arcs,
            tracks: &self.tracks,
            bands: self.bands.strip(),
            thumb: self.bands.thumb(),
            vertical: self.geometry.as_ref().is_some_and(|g| g.vertical),
            scrollbar: self.geometry.as_ref().and_then(|g| g.scrollbar),
            tooltip: self.tooltip.as_ref(),
            summary: &self.summary,
            unbound: &self.unbound,
        }
    }

    /// The time a time series shows now.
    fn shown(&self) -> Option<Shown> {
        if !matches!(self.spec, ChartSpec::TimeSeries(_)) {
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

    /// The unit the value axis is in: the one value's field's, for an
    /// aggregate that keeps it.
    fn value_unit(&self) -> Option<String> {
        let values = self.spec.values();
        let [value] = &*values else {
            return None;
        };
        let keeps = matches!(
            value.aggregate.as_str(),
            "sum" | "average" | "minimum" | "maximum"
        );
        let field = self.fields.get(&value.field?)?;
        keeps.then(|| field.unit.clone()).flatten()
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
        if self.spec.continuous() {
            return self.lay_out_continuous();
        }
        if !matches!(self.spec, ChartSpec::Bar(_)) {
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
        let scale = Scale::new(self.numbers(), intervals);
        let labels = self.tick_labels(&scale);
        let widest = labels.iter().map(|(_, w)| *w).fold(0.0, f32::max);
        // The plot's edges sit on dots, and on whole cells for a terminal.
        let (gx, gy) = match self.measurer.cells() {
            true => (1.0, 1.0),
            false => (s.dots_x, s.dots_y),
        };
        let left = ((widest + cw).min(s.width * 0.4) * gx).ceil() / gx;
        let right = (s.width * s.dots_x).floor() / s.dots_x;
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
        });
    }

    /// The value axis's tick labels, as Stable Text with their widths.
    fn tick_labels(&mut self, scale: &Scale) -> Vec<(String, f32)> {
        let unit = self.value_unit();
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

    /// The paint column `col` has had, if any.
    fn paints_of(&self, col: Key) -> Option<Paint> {
        let i = self.paints.iter().position(|&k| k == col)?;
        Some(Paint::Series(i as u32))
    }

    fn paint(&mut self, col: Key) -> Paint {
        let i = match self.paints.iter().position(|&k| k == col) {
            Some(i) => i,
            None => {
                self.paints.push(col);
                self.paints.len() - 1
            }
        };
        Paint::Series(i as u32)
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
        let Some(category) = self.spec.category() else {
            return String::new();
        };
        (self.labels.get(row).cloned().flatten())
            .map_or_else(String::new, |l| self.stable(&l, Some(category)))
    }

    /// The marks and texts for the frame, as the chart's type lays them out.
    fn marks(&mut self) -> Marks {
        let mut marks = Marks::default();
        let Some(g) = self.geometry.clone() else {
            return marks;
        };
        if !self.unbound.is_empty() {
            return marks;
        }
        match self.spec {
            ChartSpec::Bar(_) => {
                let (bars, texts, legend) = self.bar_marks(&g);
                (marks.bars, marks.texts, marks.legend) = (bars, texts, legend);
            }
            ChartSpec::Stat(_) => self.stat_marks(&g, &mut marks),
            ChartSpec::Gauge(_) => self.gauge_marks(&g, &mut marks),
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
        let at = |v: f64| snap_y(scale.at(v, plot.y, bottom));
        let base = at(0.0);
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
                let top = plotted.map_or(base, at);
                let paint = self.paint(col);
                bars.push(BarMark {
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
        // Category ticks under their bands, every `stride`th so the widest
        // fits.
        let x = self.spec.category();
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
                let paint = self.paint(col);
                legend.push(LegendEntry {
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
        let values = self.spec.values();
        let series = self.spec.series();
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

/// A value as a number to plot; `None` for one that is not a number.
fn number(value: &Value) -> Option<f64> {
    match *value {
        Value::Int(n) => Some(n as f64),
        Value::UInt(n) => Some(n as f64),
        Value::Number(n) if n.is_finite() => Some(n),
        _ => None,
    }
}
