//! Drawing a Chart Snapshot: bars in block characters to an eighth of a
//! cell, ticks, and the legend.

use binnacle_chart::{ChartSnapshot, Paint, TextStyle};
use binnacle_format::palette::{self, Ansi16, Swatch};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use crate::theme::ColorSupport;

/// The colours a chart's semantic Paint maps to, and the style of its
/// texts. Build one from the palette ([`ChartTheme::dark`] and friends) or
/// override its fields.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartTheme {
    /// Series and category colours, by index modulo their count.
    pub series: Vec<Color>,
    pub tick: Style,
    pub legend: Style,
}

fn rgb(c: palette::Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

fn ansi(c: Ansi16) -> Color {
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
    fn of(colour: impl Fn(Swatch) -> Color) -> ChartTheme {
        ChartTheme {
            series: palette::SERIES.iter().map(|&s| colour(s)).collect(),
            tick: Style::new().add_modifier(Modifier::DIM),
            legend: Style::new(),
        }
    }

    /// The palette's colours for a dark background.
    pub fn dark() -> ChartTheme {
        ChartTheme::of(|s| rgb(s.dark))
    }

    /// The palette's colours for a light background.
    pub fn light() -> ChartTheme {
        ChartTheme::of(|s| rgb(s.light))
    }

    /// The palette's ANSI colours, for a terminal without RGB.
    pub fn ansi() -> ChartTheme {
        ChartTheme::of(|s| ansi(s.ansi))
    }

    /// The dark theme where the terminal shows RGB, else the ANSI one.
    pub fn for_support(support: ColorSupport) -> ChartTheme {
        match support {
            ColorSupport::TrueColor => ChartTheme::dark(),
            ColorSupport::Ansi16 => ChartTheme::ansi(),
        }
    }

    fn paint(&self, paint: Paint) -> Color {
        let i = match paint {
            Paint::Series(i) | Paint::Category(i) => i as usize,
            _ => 0,
        };
        match self.series.len() {
            0 => Color::Reset,
            n => self.series[i % n],
        }
    }
}

/// Eighths of a cell filled from the bottom, and from the top.
const LOWER: [char; 8] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇'];
const UPPER: [char; 8] = [' ', '▔', '▔', '▀', '▀', '▀', '▀', '▀'];

/// Draws `snapshot` into `area` of `buf`: the Chart laid out in whole
/// cells, its bars at eighths of a cell high.
pub fn render_chart(
    snapshot: &ChartSnapshot<'_>,
    theme: &ChartTheme,
    area: Rect,
    buf: &mut Buffer,
) {
    let area = area.intersection(buf.area);
    let (right, bottom) = (area.right() as i64, area.bottom() as i64);
    let mut put = |x: i64, y: i64, symbol: &str, style: Style| {
        let (x, y) = (x + i64::from(area.x), y + i64::from(area.y));
        if x >= i64::from(area.x) && x < right && y >= i64::from(area.y) && y < bottom {
            buf[(x as u16, y as u16)]
                .set_symbol(symbol)
                .set_style(style);
        }
    };
    for bar in snapshot.bars {
        let colour = Style::new().fg(theme.paint(bar.paint));
        let r = bar.rect;
        // In eighths of a cell, the bar's top and bottom.
        let top = (r.y * 8.0).round() as i64;
        let end = ((r.y + r.height) * 8.0).round() as i64;
        let (x0, x1) = (r.x.round() as i64, (r.x + r.width).round() as i64);
        for row in top.div_euclid(8)..=(end - 1).div_euclid(8) {
            let (cell_top, cell_end) = (row * 8, row * 8 + 8);
            let filled = end.min(cell_end) - top.max(cell_top);
            let symbol = if filled >= 8 {
                '█'
            } else if end >= cell_end {
                LOWER[filled as usize]
            } else {
                UPPER[filled as usize]
            };
            if symbol == ' ' {
                continue;
            }
            let symbol = symbol.to_string();
            for x in x0..x1 {
                put(x, row, &symbol, colour);
            }
        }
    }
    for entry in snapshot.legend {
        let style = Style::new().fg(theme.paint(entry.paint));
        put(
            entry.swatch.x.round() as i64,
            entry.swatch.y.round() as i64,
            "■",
            style,
        );
    }
    for text in snapshot.texts {
        let style = match text.style {
            TextStyle::Tick => theme.tick,
            TextStyle::Legend => theme.legend,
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
