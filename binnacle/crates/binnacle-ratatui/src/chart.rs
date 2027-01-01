//! Drawing a Chart Snapshot: bars in block characters to an eighth of a
//! cell, rings, lines, areas and points in braille, ticks, the legend and
//! the band axis's scrollbar.

use binnacle_chart::{
    ArcMark, ChartSnapshot, LineMark, Paint, PointMark, Resolution, SeriesStyle, TextStyle, Variant,
};
use binnacle_format::palette::{self, Ansi16, Level, Swatch};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::canvas::{Canvas, Context, Line as Segment, Points};
use ratatui::widgets::{Block, Clear, Widget};

use crate::theme::ColorSupport;

/// The colours a chart's semantic Paint maps to, and the style of its
/// texts. Build one from the palette ([`ChartTheme::dark`] and friends) or
/// override its fields.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartTheme {
    /// Series and category colours, by index modulo their count.
    pub series: Vec<Color>,
    /// The level colours: `ok`, `warn`, `critical`, `neutral`.
    pub levels: [Color; 4],
    pub tick: Style,
    pub legend: Style,
    /// Behind the focused (or hovered) bar, the plot's height.
    pub focus: Style,
    /// The tooltip's box and text.
    pub tooltip: Style,
    /// A stat's or a gauge's value, and its title or label.
    pub value: Style,
    pub label: Style,
    /// A gauge's unfilled track, and the scrollbar's.
    pub track: Style,
    /// The scrollbar's thumb.
    pub thumb: Style,
    /// A label on a mark (a run's state), over the mark's colour.
    pub mark: Style,
    /// How a declared colour (`Paint::Declared`) is drawn.
    pub declared: Declared,
}

/// How a theme draws a declared colour: its dark or light value, or the
/// ANSI colour nearest its dark one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Declared {
    Dark,
    Light,
    Ansi,
}

impl Declared {
    fn color(self, c: palette::Color) -> Color {
        match self {
            Declared::Dark => rgb(c.dark),
            Declared::Light => rgb(c.light),
            Declared::Ansi => nearest_ansi(c.dark),
        }
    }
}

fn rgb(c: palette::Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

pub(crate) fn ansi(c: Ansi16) -> Color {
    match c {
        Ansi16::Black => Color::Black,
        Ansi16::Red => Color::Red,
        Ansi16::Green => Color::Green,
        Ansi16::Yellow => Color::Yellow,
        Ansi16::Blue => Color::Blue,
        Ansi16::Magenta => Color::Magenta,
        Ansi16::Cyan => Color::Cyan,
        Ansi16::Gray => Color::Gray,
        Ansi16::DarkGray => Color::DarkGray,
        Ansi16::LightRed => Color::LightRed,
        Ansi16::LightGreen => Color::LightGreen,
        Ansi16::LightYellow => Color::LightYellow,
        Ansi16::LightBlue => Color::LightBlue,
        Ansi16::LightMagenta => Color::LightMagenta,
        Ansi16::LightCyan => Color::LightCyan,
        Ansi16::White => Color::White,
    }
}

impl ChartTheme {
    fn of(colour: impl Fn(Swatch) -> Color, declared: Declared) -> ChartTheme {
        ChartTheme {
            declared,
            series: palette::SERIES.iter().map(|&s| colour(s)).collect(),
            levels: Level::ALL.map(|l| colour(l.swatch())),
            tick: Style::new().add_modifier(Modifier::DIM),
            legend: Style::new(),
            focus: Style::new().bg(Color::DarkGray),
            tooltip: Style::new(),
            value: Style::new().add_modifier(Modifier::BOLD),
            label: Style::new(),
            track: Style::new().fg(Color::DarkGray),
            thumb: Style::new(),
            mark: Style::new().fg(Color::Black),
        }
    }

    /// The palette's colours for a dark background.
    pub fn dark() -> ChartTheme {
        ChartTheme::of(|s| rgb(s.dark), Declared::Dark)
    }

    /// The palette's colours for a light background.
    pub fn light() -> ChartTheme {
        ChartTheme::of(|s| rgb(s.light), Declared::Light)
    }

    /// The palette's ANSI colours, for a terminal without RGB.
    pub fn ansi() -> ChartTheme {
        ChartTheme::of(|s| ansi(s.ansi), Declared::Ansi)
    }

    /// The dark theme where the terminal shows RGB, else the ANSI one.
    pub fn for_support(support: ColorSupport) -> ChartTheme {
        match support {
            ColorSupport::TrueColor => ChartTheme::dark(),
            ColorSupport::Ansi16 => ChartTheme::ansi(),
        }
    }

    /// The colour of `paint`, a declared one from `declared` (the
    /// Snapshot's `colors`).
    fn paint(&self, paint: Paint, declared: &[palette::Color]) -> Color {
        let i = match paint {
            Paint::Series(i) | Paint::Category(i) => i as usize,
            Paint::Level(level) => {
                let at = Level::ALL.iter().position(|&l| l == level).unwrap_or(3);
                return self.levels[at];
            }
            Paint::Declared(n) => {
                return declared
                    .get(n as usize)
                    .map_or(Color::Reset, |&c| self.declared.color(c));
            }
            _ => 0,
        };
        match self.series.len() {
            0 => Color::Reset,
            n => self.series[i % n],
        }
    }
}

/// The nearest of the 16 ANSI colours to `c`, for a declared colour on a
/// terminal without RGB.
fn nearest_ansi(c: palette::Rgb) -> Color {
    const ANSI: [(Ansi16, (u8, u8, u8)); 16] = [
        (Ansi16::Black, (0, 0, 0)),
        (Ansi16::Red, (205, 0, 0)),
        (Ansi16::Green, (0, 205, 0)),
        (Ansi16::Yellow, (205, 205, 0)),
        (Ansi16::Blue, (0, 0, 238)),
        (Ansi16::Magenta, (205, 0, 205)),
        (Ansi16::Cyan, (0, 205, 205)),
        (Ansi16::Gray, (229, 229, 229)),
        (Ansi16::DarkGray, (127, 127, 127)),
        (Ansi16::LightRed, (255, 0, 0)),
        (Ansi16::LightGreen, (0, 255, 0)),
        (Ansi16::LightYellow, (255, 255, 0)),
        (Ansi16::LightBlue, (92, 92, 255)),
        (Ansi16::LightMagenta, (255, 0, 255)),
        (Ansi16::LightCyan, (0, 255, 255)),
        (Ansi16::White, (255, 255, 255)),
    ];
    let d = |(r, g, b): (u8, u8, u8)| {
        let sq = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
        sq(r, c.0) + sq(g, c.1) + sq(b, c.2)
    };
    let (nearest, _) = (ANSI.iter())
        .min_by_key(|(_, rgb)| d(*rgb))
        .expect("sixteen");
    ansi(*nearest)
}

/// A whole cell of a fill in `variant`: solid, or past the palette's six
/// a hatch one way and then the other; a picked one shaded.
fn fill(variant: Variant, picked: bool) -> &'static str {
    match (picked, variant) {
        (true, _) => "▓",
        (false, Variant::Second) => "▚",
        (false, Variant::Third) => "▞",
        _ => "█",
    }
}

/// The stretches of a line from `a` to `b` that `dash` draws, its dash and
/// gap along the line's length, starting `phase` into the pattern; and
/// the phase at `b`.
fn dashes(a: (f64, f64), b: (f64, f64), dash: [f32; 2], phase: f64) -> (Vec<[(f64, f64); 2]>, f64) {
    let (on, off) = (f64::from(dash[0]), f64::from(dash[1]));
    let period = on + off;
    let length = (b.0 - a.0).hypot(b.1 - a.1);
    if length <= 0.0 || period <= 0.0 {
        return (Vec::new(), phase);
    }
    let at = |t: f64| {
        (
            a.0 + (b.0 - a.0) * t / length,
            a.1 + (b.1 - a.1) * t / length,
        )
    };
    let mut out = Vec::new();
    // `t` along the line, `p` its place in the pattern.
    let (mut t, mut p) = (0.0, phase % period);
    while t < length {
        let left = if p < on { on - p } else { period - p };
        let step = left.min(length - t);
        if p < on {
            out.push([at(t), at(t + step)]);
        }
        t += step;
        p = (p + step) % period;
    }
    (out, p)
}

/// Eighths of a cell filled from the bottom, and from the top.
const LOWER: [char; 8] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇'];
const UPPER: [char; 8] = [' ', '▔', '▔', '▀', '▀', '▀', '▀', '▀'];

/// Eighths of a cell filled from the left.
const LEFT: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];

/// Draws `snapshot` into `area` of `buf`: the Chart laid out in whole
/// cells, its bars at eighths of a cell (a bar gauge's across, the others'
/// up), its rings in braille dots. The focused or hovered mark has the
/// focus style behind it (down the plot for a bar), a picked bar is
/// shaded `▓`, and the tooltip is a box beside its mark. Only a bar's full
/// cells can be shaded, as an eighth block has no shaded form, so a pick on
/// a bar shorter than a cell does not show.
pub fn render_chart(
    snapshot: &ChartSnapshot<'_>,
    theme: &ChartTheme,
    area: Rect,
    buf: &mut Buffer,
) {
    let area = area.intersection(buf.area);
    let plot = snapshot.plot;
    let mut highlight = |r: binnacle_core::Rect| {
        let (x0, x1) = (r.x.round() as i64, (r.x + r.width).round() as i64);
        let (y0, y1) = (r.y.round() as i64, (r.y + r.height).round() as i64);
        for y in y0.max(0)..y1.min(i64::from(area.height)) {
            for x in x0.max(0)..x1.min(i64::from(area.width)) {
                buf[(area.x + x as u16, area.y + y as u16)].set_style(theme.focus);
            }
        }
    };
    let lit = |f: binnacle_chart::MarkFlags| f.focused || f.hovered;
    for (i, bar) in snapshot.bars.iter().enumerate() {
        if !lit(bar.flags) {
            continue;
        }
        // A bar gauge's line, else the bar's column down the plot.
        highlight(match snapshot.tracks.get(i) {
            Some(&track) => track,
            None => binnacle_core::Rect {
                y: plot.y,
                height: plot.height,
                ..bar.rect
            },
        });
    }
    for arc in snapshot.arcs.iter().filter(|a| lit(a.flags)) {
        highlight(arc.bounds());
    }
    for run in snapshot.runs.iter().filter(|r| lit(r.flags)) {
        highlight(run.rect);
    }
    for point in snapshot.points.iter().filter(|p| lit(p.flags)) {
        highlight(binnacle_core::Rect {
            x: point.x.floor(),
            y: plot.y,
            width: 1.0,
            height: plot.height,
        });
    }
    draw(snapshot, theme, area, buf);
    draw_resolution(snapshot, theme, area, buf);
    if let Some(tooltip) = snapshot.tooltip {
        draw_tooltip(tooltip, theme, snapshot.colors, area, buf);
    }
}

/// A raw time series's level of detail, quietly, at the right of the top
/// line or else of the tick line, where nothing is drawn: `rows`, `rows,
/// dense`, or `M4` and the buckets' width.
fn draw_resolution(snapshot: &ChartSnapshot<'_>, theme: &ChartTheme, area: Rect, buf: &mut Buffer) {
    let Some(shown) = snapshot.shown else { return };
    let text = match shown.resolution {
        Resolution::Rows { dense: false } => "rows".to_owned(),
        Resolution::Rows { dense: true } => "rows, dense".to_owned(),
        Resolution::Buckets {
            width_ms,
            pixel: true,
        } => format!("M4 {}", duration(width_ms)),
        Resolution::Buckets { pixel: false, .. } => return,
    };
    let width = text.chars().count() as u16;
    let plot = snapshot.plot;
    let right = (plot.x + plot.width).round() as u16;
    if width + 1 >= right {
        return;
    }
    let x = area.x + right - width;
    let rows = [area.y, area.y + (plot.y + plot.height).round() as u16];
    for y in rows {
        if y >= area.bottom() {
            continue;
        }
        let blank = (x - 1..x + width).all(|x| buf[(x, y)].symbol() == " ");
        if blank {
            buf.set_string(x, y, &text, theme.tick);
            return;
        }
    }
}

/// Milliseconds as a short duration: `250ms`, `4.5s`, `12m`, `3h`.
fn duration(ms: i64) -> String {
    let trim = |v: f64| {
        let s = format!("{v:.1}");
        s.strip_suffix(".0").map_or(s.clone(), str::to_owned)
    };
    match ms {
        ms if ms < 1000 => format!("{ms}ms"),
        ms if ms < 60_000 => format!("{}s", trim(ms as f64 / 1000.0)),
        ms if ms < 3_600_000 => format!("{}m", trim(ms as f64 / 60_000.0)),
        ms => format!("{}h", trim(ms as f64 / 3_600_000.0)),
    }
}

/// A time series's lines, areas and points in braille over the plot: a
/// line joins each point to the next unless the next follows a gap, an
/// area fills each dot column between them down to their base, and a
/// picked point is drawn `●` over its cell.
fn draw_lines(snapshot: &ChartSnapshot<'_>, theme: &ChartTheme, area: Rect, buf: &mut Buffer) {
    let plot = snapshot.plot;
    let (x0, y0) = (plot.x.floor().max(0.0), plot.y.floor().max(0.0));
    let (x1, y1) = ((plot.x + plot.width).ceil(), (plot.y + plot.height).ceil());
    let cells = Rect::new(
        area.x + x0 as u16,
        area.y + y0 as u16,
        (x1 - x0) as u16,
        (y1 - y0) as u16,
    )
    .intersection(area);
    if cells.is_empty() || snapshot.lines.is_empty() {
        return;
    }
    // The canvas's y runs up; a cell's dots sit at its quarters.
    let up = |y: f32| f64::from(y1 - y);
    let across = |x: f32| f64::from(x);
    let draw = |ctx: &mut Context<'_>, line: &LineMark| {
        let colour = theme.paint(line.paint, snapshot.colors);
        let points: &[PointMark] =
            &snapshot.points[line.start..line.end.min(snapshot.points.len())];
        match line.style {
            SeriesStyle::Points => {
                let coords: Vec<(f64, f64)> =
                    points.iter().map(|p| (across(p.x), up(p.y))).collect();
                ctx.draw(&Points {
                    coords: &coords,
                    color: colour,
                });
            }
            _ => {
                // A pixel-wide bucket: the line comes in at its first value
                // and runs down its column from its greatest to its least,
                // and an area fills its column up to the greatest.
                for p in points {
                    let Some(e) = p.extent else { continue };
                    if line.style == SeriesStyle::Area {
                        ctx.draw(&Segment {
                            x1: across(p.x),
                            y1: up(p.base),
                            x2: across(p.x),
                            y2: up(e.high),
                            color: colour,
                        });
                    }
                    ctx.draw(&Segment {
                        x1: across(p.x),
                        y1: up(e.low),
                        x2: across(p.x),
                        y2: up(e.high),
                        color: colour,
                    });
                }
                let mut phase = 0.0;
                for pair in points.windows(2) {
                    let (a, b) = (&pair[0], &pair[1]);
                    if b.gap {
                        phase = 0.0;
                        continue;
                    }
                    let entry = b.extent.map_or(b.y, |e| e.first);
                    if line.style == SeriesStyle::Area {
                        let mut x = a.x;
                        while x <= b.x {
                            let t = if b.x > a.x {
                                (x - a.x) / (b.x - a.x)
                            } else {
                                0.0
                            };
                            let top = a.y + (entry - a.y) * t;
                            let base = a.base + (b.base - a.base) * t;
                            ctx.draw(&Segment {
                                x1: across(x),
                                y1: up(base),
                                x2: across(x),
                                y2: up(top),
                                color: colour,
                            });
                            x += 0.5;
                        }
                    }
                    let (from, to) = ((across(a.x), up(a.y)), (across(b.x), up(entry)));
                    let stretches = match line.dash {
                        // A dashed line, its pattern running on across
                        // its points.
                        Some(dash) => {
                            let (stretches, next) = dashes(from, to, dash, phase);
                            phase = next;
                            stretches
                        }
                        None => vec![[from, to]],
                    };
                    for [(x1, y1), (x2, y2)] in stretches {
                        ctx.draw(&Segment {
                            x1,
                            y1,
                            x2,
                            y2,
                            color: colour,
                        });
                    }
                }
                // A point alone between gaps still shows.
                let alone: Vec<(f64, f64)> = (points.iter().enumerate())
                    .filter(|(i, p)| {
                        let next_gap = points.get(i + 1).is_none_or(|n| n.gap);
                        (*i == 0 || p.gap) && next_gap
                    })
                    .map(|(_, p)| (across(p.x), up(p.y)))
                    .collect();
                ctx.draw(&Points {
                    coords: &alone,
                    color: colour,
                });
            }
        }
    };
    let mut scratch = Buffer::empty(cells);
    Canvas::default()
        .marker(Marker::Braille)
        .x_bounds([f64::from(x0), f64::from(x1)])
        .y_bounds([0.0, f64::from(y1 - y0)])
        .paint(|ctx| {
            for line in snapshot.lines {
                draw(ctx, line);
                ctx.layer();
            }
        })
        .render(cells, &mut scratch);
    // The canvas paints its whole area's background: only its dots go
    // over what is drawn already, the focus style behind them.
    for y in cells.top()..cells.bottom() {
        for x in cells.left()..cells.right() {
            let dot = &scratch[(x, y)];
            if dot.symbol() != " " {
                let (symbol, fg) = (dot.symbol().to_owned(), dot.fg);
                buf[(x, y)].set_symbol(&symbol).set_fg(fg);
            }
        }
    }
    for point in snapshot.points.iter().filter(|p| p.flags.picked) {
        let (x, y) = (point.x.floor() as i64, point.y.floor() as i64);
        let (x, y) = (x + i64::from(area.x), y + i64::from(area.y));
        if cells.contains(ratatui::layout::Position::new(x as u16, y as u16)) && x >= 0 && y >= 0 {
            let style = Style::new().fg(theme.paint(point.paint, snapshot.colors));
            buf[(x as u16, y as u16)].set_symbol("●").set_style(style);
        }
    }
}

/// The tooltip's box: its title, then a row per mark with its swatch.
fn draw_tooltip(
    tooltip: &binnacle_chart::Tooltip,
    theme: &ChartTheme,
    declared: &[palette::Color],
    area: Rect,
    buf: &mut Buffer,
) {
    let bold = theme.tooltip.add_modifier(Modifier::BOLD);
    let mut lines = vec![Line::styled(tooltip.title.clone(), bold)];
    for row in &tooltip.rows {
        let swatch = Span::styled("■ ", Style::new().fg(theme.paint(row.paint, declared)));
        let text = Span::styled(format!("{}  {}", row.title, row.value), theme.tooltip);
        lines.push(Line::from(vec![swatch, text]));
        // A bucket's figures under its row, a few to a line.
        let mut line = String::new();
        for (name, value) in &row.figures {
            let figure = format!("{name} {value}");
            if !line.is_empty() && line.chars().count() + figure.chars().count() > 28 {
                lines.push(Line::styled(format!("  {line}"), theme.tick));
                line.clear();
            }
            if !line.is_empty() {
                line.push_str(", ");
            }
            line.push_str(&figure);
        }
        if !line.is_empty() {
            lines.push(Line::styled(format!("  {line}"), theme.tick));
        }
    }
    let inner = lines.iter().map(Line::width).max().unwrap_or(0) as u16;
    let width = (inner + 2).min(area.width);
    let height = (lines.len() as u16 + 2).min(area.height);
    if width < 3 || height < 3 {
        return;
    }
    // Beside the mark's top: right of it where it fits, else left.
    let (ax, ay) = (
        tooltip.anchor.0.round() as i64,
        tooltip.anchor.1.round() as i64,
    );
    let x = match ax + 2 + i64::from(width) <= i64::from(area.width) {
        true => ax + 2,
        false => (ax - 2 - i64::from(width)).max(0),
    };
    let y = (ay - 1).clamp(0, i64::from(area.height - height));
    let rect = Rect::new(area.x + x as u16, area.y + y as u16, width, height);
    Clear.render(rect, buf);
    let block = Block::bordered().style(theme.tooltip);
    let inside = block.inner(rect);
    block.render(rect, buf);
    for (i, line) in lines.iter().enumerate().take(inside.height as usize) {
        buf.set_line(inside.x, inside.y + i as u16, line, inside.width);
    }
}

fn draw(snapshot: &ChartSnapshot<'_>, theme: &ChartTheme, area: Rect, buf: &mut Buffer) {
    let area = area.intersection(buf.area);
    draw_lines(snapshot, theme, area, buf);
    let (right, bottom) = (area.right() as i64, area.bottom() as i64);
    let mut put = |x: i64, y: i64, symbol: &str, style: Style| {
        let (x, y) = (x + i64::from(area.x), y + i64::from(area.y));
        if x >= i64::from(area.x) && x < right && y >= i64::from(area.y) && y < bottom {
            buf[(x as u16, y as u16)]
                .set_symbol(symbol)
                .set_style(style);
        }
    };
    // A state timeline's runs fill their cells in their colour, a mixed
    // bucket shaded in the neutral one; a cell holds the run that covers
    // most of it.
    for run in snapshot.runs {
        let colour = |p| theme.paint(p, snapshot.colors);
        let (colour, symbol) = match run.mixed() {
            true => (colour(Paint::Level(Level::Neutral)), "░"),
            false => (colour(run.paint), fill(run.variant, run.flags.picked)),
        };
        // A solid run fills its cells; a shaded or hatched one shows its
        // glyph.
        let style = match symbol {
            "█" => Style::new().fg(colour).bg(colour),
            _ => Style::new().fg(colour),
        };
        let r = run.rect;
        let (x0, x1) = (r.x.round() as i64, (r.x + r.width).round() as i64);
        let y = r.y.round() as i64;
        for x in x0..x1.max(x0 + 1) {
            put(x, y, symbol, style);
        }
    }
    for track in snapshot.tracks {
        let y = track.y.round() as i64;
        for x in track.x.round() as i64..(track.x + track.width).round() as i64 {
            put(x, y, "░", theme.track);
        }
    }
    if snapshot.vertical {
        // A bar gauge's fills run across, to an eighth of a cell.
        for bar in snapshot.bars {
            let colour = Style::new().fg(theme.paint(bar.paint, snapshot.colors));
            let r = bar.rect;
            let (x0, end) = (r.x.round() as i64, ((r.x + r.width) * 8.0).round() as i64);
            let y = r.y.round() as i64;
            for x in x0..end.div_euclid(8) {
                put(x, y, fill(bar.variant, bar.flags.picked), colour);
            }
            let part = end.rem_euclid(8) as usize;
            if part > 0 {
                put(end.div_euclid(8), y, &LEFT[part].to_string(), colour);
            }
        }
    }
    for arc in snapshot.arcs {
        draw_arc(arc, theme, snapshot.colors, &mut put);
    }
    if let Some(bar) = snapshot.scrollbar {
        let along = |r: binnacle_core::Rect| match snapshot.vertical {
            true => (r.y, r.height),
            false => (r.x, r.width),
        };
        let (start, length) = along(bar);
        let t = snapshot.thumb;
        let size = ((t.size as f32) * length).round().max(1.0);
        let first = start + ((t.fraction as f32) * (length - size)).round();
        for i in start.round() as i64..(start + length).round() as i64 {
            let on = i as f32 >= first && (i as f32) < first + size;
            let (symbol, style) = match (on, snapshot.vertical) {
                (true, true) => ("┃", theme.thumb),
                (true, false) => ("━", theme.thumb),
                (false, true) => ("│", theme.track),
                (false, false) => ("─", theme.track),
            };
            match snapshot.vertical {
                true => put(bar.x.round() as i64, i, symbol, style),
                false => put(i, bar.y.round() as i64, symbol, style),
            }
        }
    }
    for bar in snapshot.bars.iter().filter(|_| !snapshot.vertical) {
        let colour = Style::new().fg(theme.paint(bar.paint, snapshot.colors));
        let r = bar.rect;
        // In eighths of a cell, the bar's top and bottom.
        let top = (r.y * 8.0).round() as i64;
        let end = ((r.y + r.height) * 8.0).round() as i64;
        let (x0, x1) = (r.x.round() as i64, (r.x + r.width).round() as i64);
        for row in top.div_euclid(8)..=(end - 1).div_euclid(8) {
            let (cell_top, cell_end) = (row * 8, row * 8 + 8);
            let filled = end.min(cell_end) - top.max(cell_top);
            let symbol = if filled >= 8 {
                fill(bar.variant, bar.flags.picked).to_owned()
            } else if end >= cell_end {
                LOWER[filled as usize].to_string()
            } else {
                UPPER[filled as usize].to_string()
            };
            if symbol == " " {
                continue;
            }
            for x in x0..x1 {
                put(x, row, &symbol, colour);
            }
        }
    }
    for entry in snapshot.legend {
        let style = Style::new().fg(theme.paint(entry.paint, snapshot.colors));
        let swatch = match entry.variant {
            Variant::Solid => "■",
            variant => fill(variant, false),
        };
        put(
            entry.swatch.x.round() as i64,
            entry.swatch.y.round() as i64,
            swatch,
            style,
        );
    }
    for text in snapshot.texts {
        let style = match text.style {
            TextStyle::Tick => theme.tick,
            TextStyle::Legend => theme.legend,
            TextStyle::Value => theme.value,
            TextStyle::Label => theme.label,
            TextStyle::Mark => theme.mark,
        };
        let (x, y) = (text.x.round() as i64, text.y.round() as i64);
        if y < 0 || y >= i64::from(area.height) || x < 0 || x >= i64::from(area.width) {
            continue;
        }
        let width = (i64::from(area.width) - x) as usize;
        buf.set_stringn(
            area.x + x as u16,
            area.y + y as u16,
            &text.text,
            width,
            style,
        );
    }
}

/// The braille dot bits of a cell's two columns and four rows.
const BRAILLE: [[u32; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];

/// A ring sector in braille, each cell coloured as most of its dots are:
/// the filled share in the mark's paint, the rest as the track. A share
/// smaller than half a cell's dots therefore shows as an empty ring; the
/// value beside it still says it.
fn draw_arc(
    arc: &ArcMark,
    theme: &ChartTheme,
    declared: &[palette::Color],
    put: &mut impl FnMut(i64, i64, &str, Style),
) {
    let b = arc.bounds();
    let (rx, ry) = arc.radius;
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    let tau = std::f32::consts::TAU;
    let fill = Style::new().fg(theme.paint(arc.paint, declared));
    for y in b.y.floor() as i64..(b.y + b.height).ceil() as i64 {
        for x in b.x.floor() as i64..(b.x + b.width).ceil() as i64 {
            let (mut bits, mut filled, mut dots) = (0u32, 0, 0);
            for (col, rows) in BRAILLE.iter().enumerate() {
                for (row, bit) in rows.iter().enumerate() {
                    let px = x as f32 + (col as f32 + 0.5) / 2.0;
                    let py = y as f32 + (row as f32 + 0.5) / 4.0;
                    let (nx, ny) = ((px - arc.centre.0) / rx, (py - arc.centre.1) / ry);
                    let r = (nx * nx + ny * ny).sqrt();
                    if r > 1.0 || r < arc.inner {
                        continue;
                    }
                    // Counter-clockwise from +x with y down the surface;
                    // the sector runs clockwise from `start`.
                    let angle = (-ny).atan2(nx);
                    let along = (arc.start - angle).rem_euclid(tau);
                    if along > arc.sweep + 1e-4 {
                        continue;
                    }
                    bits |= bit;
                    dots += 1;
                    if along <= arc.fraction * arc.sweep {
                        filled += 1;
                    }
                }
            }
            if bits == 0 {
                continue;
            }
            let symbol = char::from_u32(0x2800 + bits).unwrap_or(' ').to_string();
            let style = if 2 * filled >= dots && filled > 0 {
                fill
            } else {
                theme.track
            };
            put(x, y, &symbol, style);
        }
    }
}
