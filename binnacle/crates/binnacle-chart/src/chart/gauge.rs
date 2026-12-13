//! The stat and the gauges: one figure as text, and a gauge per band and
//! value, as half rings across the plot or bars down it.

use std::f32::consts::PI;

use binnacle_core::Rect;
use binnacle_format::Value;

use super::{Chart, Geometry, Marks, number, window_row};
use crate::scale::Scale;
use crate::snapshot::{ArcMark, BarMark, MarkId, TextPlacement};
use crate::spec::{ChartSpec, GaugeStyle};
use crate::text::TextStyle;

/// A bar gauge's line, before its texts are measured.
struct Line {
    mark: MarkId,
    y: f32,
    label: String,
    value: String,
    plotted: Option<f64>,
    pending: bool,
}

/// The least width of a half-ring gauge, in characters.
const RING_CHARS: f32 = 10.0;

/// The inner edge of a ring, as a share of its radius.
const RING_INNER: f32 = 0.6;

impl Chart {
    /// How tall a unit is against its width: a terminal cell is about twice
    /// as tall as wide, so a circle's radius down is half its radius across.
    fn aspect(&self) -> f32 {
        if self.measurer.cells() { 0.5 } else { 1.0 }
    }

    /// The range the gauges fill over: the spec's, else from zero (or the
    /// least value) to 100 for a value in `%`, or a round number at or
    /// above the greatest value.
    pub(super) fn gauge_range(&self) -> (f64, f64) {
        let ChartSpec::Gauge(gauge) = &self.applied else {
            return (0.0, 1.0);
        };
        let values: Vec<f64> = self.numbers().collect();
        let least = values.iter().copied().fold(0.0, f64::min);
        let lo = gauge.min.unwrap_or(least);
        let hi = gauge
            .max
            .unwrap_or_else(|| match self.value_unit().as_deref() {
                Some("%") => 100.0,
                _ => Scale::new(values.iter().copied().chain([lo]), 4).hi,
            });
        (lo, if hi > lo { hi } else { lo + 1.0 })
    }

    /// The whole surface is the plot, with no axes; the band axis runs down
    /// it for bar gauges, a line per value, and across it otherwise.
    pub(super) fn lay_out_whole(&mut self) -> Option<Geometry> {
        let s = self.surface;
        let (lh, cw) = (self.measurer.line_height(), self.measurer.char_width());
        let (gx, gy) = match self.measurer.cells() {
            true => (1.0, 1.0),
            false => (s.dots_x, s.dots_y),
        };
        let width = (s.width * gx).floor() / gx;
        let height = (s.height * gy).floor() / gy;
        let values = self.applied.values().len().max(1) as f32;
        let count = self.bands.measure().count() as f32;
        let vertical = matches!(&self.applied, ChartSpec::Gauge(g) if g.style == GaugeStyle::Bar);
        let gauge = matches!(self.applied, ChartSpec::Gauge(_));
        // A line of gauges per value down the plot, or a ring per value at
        // least `RING_CHARS` wide across it; past the plot they scroll,
        // with a column or a line kept for the scrollbar.
        // A band never wider than the plot, so a plot narrower than one
        // ring's least width still shows a smaller ring rather than none.
        let least = (values * RING_CHARS * cw).min(width.max(0.0));
        let scrolls = match vertical {
            true => count * values * lh > height,
            false => gauge && count * least > width,
        };
        let (width, height) = match (scrolls, vertical) {
            (false, _) => (width, height),
            (true, true) => (width - cw, height),
            (true, false) => (width, height - lh),
        };
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let plot = Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        };
        let (extent, band) = match (gauge, vertical) {
            (true, true) => (height, values * lh),
            (true, false) => (width, (width / count.max(1.0)).max(least).min(width)),
            _ => (width, width),
        };
        self.bands.set_extent(extent);
        self.bands.set_default_size(band);
        self.bands.clamp_anchor();
        let scrollbar = scrolls.then_some(match vertical {
            true => Rect {
                x: width,
                y: 0.0,
                width: cw,
                height,
            },
            false => Rect {
                x: 0.0,
                y: height,
                width,
                height: lh,
            },
        });
        Some(Geometry {
            plot,
            scale: Scale::new(std::iter::empty(), 1),
            ticks: Vec::new(),
            legend: false,
            vertical,
            scrollbar,
            right: None,
            domain: None,
            x_ticks: Vec::new(),
        })
    }

    /// The band's label for a gauge: its group value, and the value's title
    /// where each band shows several values.
    fn gauge_label(&self, row: usize, col: usize) -> String {
        let values = self.applied.values();
        let band = self.band_label(row);
        let value = (values.len() > 1 || band.is_empty())
            .then(|| self.value_title(&values[col % values.len()]));
        match (band.is_empty(), value) {
            (false, Some(v)) => format!("{band} {v}"),
            (false, None) => band,
            (true, v) => v.unwrap_or_default(),
        }
    }

    /// The value held at band row `row` and column `col`, as Stable Text,
    /// with the number it plots.
    fn figure(&self, row: usize, col: usize) -> (String, Option<f64>, bool) {
        let value: Option<Value> = self.held(row, col).cloned();
        let plotted = value.as_ref().and_then(number);
        (
            self.value_text(value.as_ref(), self.measure_of(col)),
            plotted,
            value.is_none(),
        )
    }

    /// A stat: its value centred, its title under it.
    pub(super) fn stat_marks(&mut self, g: &Geometry, marks: &mut Marks) {
        let (lh, p) = (self.measurer.line_height(), g.plot);
        let (text, _, _) = self.figure(0, 0);
        let title = self.value_title(&self.applied.values()[0]);
        let middle = p.y + ((p.height - 2.0 * lh) / 2.0).max(0.0);
        for (text, style, y) in [
            (text, TextStyle::Value, middle),
            (title, TextStyle::Label, middle + lh),
        ] {
            if y + lh > p.y + p.height + 1e-3 {
                continue;
            }
            let width = self.measurer.width(&text, style);
            let x = (p.x + (p.width - width) / 2.0).max(p.x);
            marks.texts.push(TextPlacement {
                text,
                x,
                y,
                width,
                style,
            });
        }
    }

    /// The gauges: a half ring per band and value across the plot, or a
    /// track and fill per line down it, each with its label and value. A
    /// gauge only partly in view is left out rather than clipped, since a
    /// cut ring or a line without its label reads wrong; it appears once
    /// scrolled wholly into view.
    pub(super) fn gauge_marks(&mut self, g: &Geometry, marks: &mut Marks) {
        let (lh, cw) = (self.measurer.line_height(), self.measurer.char_width());
        let p = g.plot;
        let (lo, hi) = self.gauge_range();
        let share =
            |v: Option<f64>| v.map_or(0.0, |v| ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32);
        let cols = self.cols.keys.clone();
        let window = self.bands.measure().window_start();
        let strip = self.bands.strip().to_vec();
        let focused = self.focus();
        let dots_x = self.surface.dots_x;
        let snap_x = |v: f32| (v * dots_x).round() / dots_x;
        if g.vertical {
            // Labels on the left, values on the right, the track between.
            let mut lines = Vec::new();
            for item in &strip {
                let Some(key) = item.key else { continue };
                let Some(row) = window_row(item.position, window) else {
                    continue;
                };
                for (c, &col) in cols.iter().enumerate() {
                    let y = p.y + item.offset + c as f32 * lh;
                    if y < p.y - 1e-3 || y + lh > p.y + p.height + 1e-3 {
                        continue;
                    }
                    let (value, plotted, pending) = self.figure(row, c);
                    lines.push(Line {
                        mark: MarkId { key, series: col },
                        y,
                        label: self.gauge_label(row, c),
                        value,
                        plotted,
                        pending,
                    });
                }
            }
            let widths: Vec<(f32, f32)> = (lines.iter())
                .map(|l| {
                    let label = self.measurer.width(&l.label, TextStyle::Label);
                    (label, self.measurer.width(&l.value, TextStyle::Value))
                })
                .collect();
            let label_w = widths
                .iter()
                .map(|w| w.0)
                .fold(0.0, f32::max)
                .min(p.width * 0.4);
            let value_w = widths
                .iter()
                .map(|w| w.1)
                .fold(0.0, f32::max)
                .min(p.width * 0.3);
            let x0 = snap_x(p.x + label_w + cw);
            let x1 = snap_x(p.x + p.width - value_w - cw);
            for (line, (lw, vw)) in lines.into_iter().zip(widths) {
                let Line {
                    mark,
                    y,
                    label,
                    value,
                    plotted,
                    pending,
                } = line;
                let (key, col) = (mark.key, mark.series);
                let c = self.cols.keys.iter().position(|&k| k == col).unwrap_or(0);
                let paint = self.level_paint(c, col, plotted);
                if x1 > x0 {
                    let track = Rect {
                        x: x0,
                        y,
                        width: x1 - x0,
                        height: lh,
                    };
                    let fill = snap_x(track.width * share(plotted));
                    marks.tracks.push(track);
                    marks.bars.push(BarMark {
                        variant: paint.variant(),
                        rect: Rect {
                            width: fill,
                            ..track
                        },
                        key,
                        series: col,
                        value: plotted,
                        paint,
                        flags: self.flags(mark, pending, focused),
                    });
                }
                marks.texts.push(TextPlacement {
                    text: label,
                    x: p.x,
                    y,
                    width: lw.min(label_w),
                    style: TextStyle::Label,
                });
                marks.texts.push(TextPlacement {
                    text: value,
                    x: p.x + p.width - vw,
                    y,
                    width: vw,
                    style: TextStyle::Value,
                });
            }
            return;
        }
        let aspect = self.aspect();
        for item in &strip {
            let Some(key) = item.key else { continue };
            let Some(row) = window_row(item.position, window) else {
                continue;
            };
            let slot = item.size / cols.len().max(1) as f32;
            for (c, &col) in cols.iter().enumerate() {
                let left = p.x + item.offset + c as f32 * slot;
                if left < p.x - 1e-3 || left + slot > p.x + p.width + 1e-3 {
                    continue;
                }
                // The ring above its value and label.
                let room = (p.height - lh).max(0.0);
                let rx = (slot * 0.45).min(room / aspect);
                let ry = rx * aspect;
                if rx <= 0.0 {
                    continue;
                }
                // The ring and its label below, centred down the plot.
                let spare = (p.height - ry - lh).max(0.0) / 2.0;
                let top = p.y
                    + if self.measurer.cells() {
                        spare.floor()
                    } else {
                        spare
                    };
                let centre = (left + slot / 2.0, top + ry);
                let (value, plotted, pending) = self.figure(row, c);
                let label = self.gauge_label(row, c);
                let paint = self.level_paint(c, col, plotted);
                let mark = MarkId { key, series: col };
                marks.arcs.push(ArcMark {
                    variant: paint.variant(),
                    centre,
                    radius: (rx, ry),
                    inner: RING_INNER,
                    start: PI,
                    sweep: PI,
                    fraction: share(plotted),
                    key,
                    series: col,
                    value: plotted,
                    paint,
                    flags: self.flags(mark, pending, focused),
                });
                let rows = [
                    (value, TextStyle::Value, centre.1 - lh),
                    (label, TextStyle::Label, centre.1),
                ];
                for (text, style, y) in rows {
                    let width = self.measurer.width(&text, style).min(slot);
                    if y < p.y || y + lh > p.y + p.height + 1e-3 {
                        continue;
                    }
                    marks.texts.push(TextPlacement {
                        text,
                        x: (centre.0 - width / 2.0).max(left),
                        y,
                        width,
                        style,
                    });
                }
            }
        }
    }
}
